package dev.abin.phonebridge.companion;

import android.content.Context;
import android.content.SharedPreferences;
import android.net.LinkAddress;
import android.net.LinkProperties;
import android.net.Network;
import android.net.nsd.NsdManager;
import android.net.nsd.NsdServiceInfo;
import android.os.Build;
import android.os.SystemClock;
import android.util.Log;

import java.io.File;
import java.io.IOException;
import java.net.Inet4Address;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.security.GeneralSecurityException;
import java.util.LinkedHashMap;
import java.util.Map;
import java.util.Objects;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;

/**
 * Connects paired Macs to the call-audio helper on a rooted phone, without
 * adb: listens on the Wi-Fi network, advertises itself there, and runs the
 * helper as the shell user through su. One per process, shared by the service
 * and the window.
 */
final class RootLink implements LinkServer.Phone {
    enum State { OFF, NO_ROOT, WAITING_FOR_WIFI, FAILED, LISTENING }

    private static final String TAG = "PhoneBridgeLink";
    private static final String SERVICE = "_phonebridge._tcp";
    private static final String WANTED = "root_link";
    private static final long ROOT_CHECK_SECONDS = 20;
    private static final long UNMUTE_SECONDS = 5;
    private static RootLink instance;

    private final Context context;
    private final SharedPreferences preferences;
    private final PairedMacs macs;
    private final Pairing pairing = new Pairing();
    /** Keys, sockets and su are slow, so everything below runs here. */
    private final ExecutorService worker = Executors.newSingleThreadExecutor();

    private Identity identity;
    private boolean running;
    private boolean unmuted;
    private final Map<Network, InetAddress> networks = new LinkedHashMap<>();
    private Network network;
    private InetAddress address;
    private LinkServer server;
    private NsdManager.RegistrationListener advertisement;
    private volatile State state = State.OFF;
    private volatile String fingerprint;

    private RootLink(Context context) {
        this.context = context;
        preferences = context.getSharedPreferences("companion", Context.MODE_PRIVATE);
        macs = new PairedMacs(context);
    }

    static synchronized RootLink of(Context context) {
        if (instance == null) {
            instance = new RootLink(context.getApplicationContext());
        }
        return instance;
    }

    boolean isWanted() {
        return preferences.getBoolean(WANTED, false);
    }

    void setWanted(boolean wanted) {
        preferences.edit().putBoolean(WANTED, wanted).apply();
    }

    State state() {
        return state;
    }

    void start() {
        worker.execute(() -> {
            running = true;
            update();
        });
    }

    void stop() {
        worker.execute(() -> {
            running = false;
            pairing.close();
            update();
        });
    }

    void onWifi(Network joined, LinkProperties properties) {
        worker.execute(() -> {
            InetAddress found = addressOn(properties);
            if (found == null) {
                networks.remove(joined);
            } else {
                networks.put(joined, found);
            }
            followNetworks();
        });
    }

    void onWifiLost(Network left) {
        worker.execute(() -> {
            networks.remove(left);
            followNetworks();
        });
    }

    /** Stays on the current network while it lasts: a second one may be a passing camera or car. */
    private void followNetworks() {
        Network next = networks.containsKey(network) || networks.isEmpty()
                ? network : networks.keySet().iterator().next();
        InetAddress found = networks.get(next);
        if (Objects.equals(next, network) && Objects.equals(found, address)) {
            return;
        }
        closeServer();
        network = next;
        address = found;
        update();
    }

    /** For when nobody follows the networks any more: what is known now would go stale. */
    void forgetNetworks() {
        worker.execute(() -> {
            networks.clear();
            followNetworks();
        });
    }

    Map<String, String> pairedMacs() {
        return macs.all();
    }

    void unpair(String mac) {
        macs.remove(mac);
        worker.execute(() -> {
            if (server != null) {
                server.disconnect(mac);
            }
        });
    }

    void openPairing() {
        pairing.open(SystemClock.elapsedRealtime());
    }

    /** The code to show, or null when none is open. */
    String pairingCode() {
        String own = fingerprint;
        return own == null ? null : pairing.code(own, SystemClock.elapsedRealtime());
    }

    /** Brings the server in line with what is wanted and possible right now. */
    private void update() {
        if (!running) {
            closeServer();
            state = State.OFF;
            return;
        }
        if (server != null) {
            return;
        }
        if (!hasRoot()) {
            state = State.NO_ROOT;
            return;
        }
        if (!unmuted) {
            unmuted = true;
            unmute();
        }
        if (address == null) {
            state = State.WAITING_FOR_WIFI;
            return;
        }
        try {
            if (identity == null) {
                identity = Identity.load();
                fingerprint = identity.fingerprint;
            }
            // Only on the Wi-Fi address: never reachable over mobile data.
            server = new LinkServer(this, identity.keys, new InetSocketAddress(address, 0));
            advertise(server.port());
            state = State.LISTENING;
        } catch (IOException | GeneralSecurityException | RuntimeException error) {
            Log.e(TAG, "Couldn't start listening", error);
            closeServer();
            state = State.FAILED;
        }
    }

    /** Android may have killed this app in the middle of a Mac's call, the helper included. */
    private void unmute() {
        try {
            // Before a Mac can connect and mute it again.
            startHelper("unmute").waitFor(UNMUTE_SECONDS, TimeUnit.SECONDS);
        } catch (IOException noSu) {
            Log.w(TAG, "Couldn't make sure the phone isn't muted", noSu);
        } catch (InterruptedException stopping) {
            Thread.currentThread().interrupt();
        }
    }

    private void closeServer() {
        if (advertisement != null) {
            try {
                context.getSystemService(NsdManager.class).unregisterService(advertisement);
            } catch (IllegalArgumentException neverRegistered) {
                Log.w(TAG, "The advertisement was already gone", neverRegistered);
            }
            advertisement = null;
        }
        if (server != null) {
            server.close();
            server = null;
        }
    }

    private void advertise(int port) {
        NsdServiceInfo service = new NsdServiceInfo();
        // The Mac picks its phone by this; the handshake is what proves it.
        service.setServiceName("PhoneBridge-" + fingerprint.substring(0, 16));
        service.setServiceType(SERVICE);
        service.setPort(port);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            service.setNetwork(network);
        }
        advertisement = new Advertisement();
        context.getSystemService(NsdManager.class)
                .registerService(service, NsdManager.PROTOCOL_DNS_SD, advertisement);
    }

    private static InetAddress addressOn(LinkProperties properties) {
        InetAddress other = null;
        for (LinkAddress candidate : properties.getLinkAddresses()) {
            InetAddress found = candidate.getAddress();
            if (found instanceof Inet4Address) {
                return found;
            }
            if (other == null && !found.isLinkLocalAddress()) {
                other = found;
            }
        }
        return other;
    }

    /** Without root, su is missing or fails; a root manager may ask the user here. */
    private boolean hasRoot() {
        try {
            Process su = new ProcessBuilder("su", "2000", "-c", "true").start();
            boolean finished = su.waitFor(ROOT_CHECK_SECONDS, TimeUnit.SECONDS);
            su.destroy();
            return finished && su.exitValue() == 0;
        } catch (IOException noSu) {
            return false;
        } catch (InterruptedException stopping) {
            Thread.currentThread().interrupt();
            return false;
        }
    }

    @Override
    public Process startHelper(String arguments) throws IOException {
        // This app's own APK holds the helper, and every user can read it.
        String apk = context.getPackageCodePath();
        // As the shell user, which holds the call-audio permissions; root itself isn't needed.
        return new ProcessBuilder("su", "2000", "-c", "CLASSPATH='" + apk
                + "' exec app_process / dev.abin.phonebridge.Main " + arguments)
                .redirectError(new File("/dev/null"))
                .start();
    }

    @Override
    public boolean isPaired(String mac) {
        return macs.contains(mac);
    }

    @Override
    public boolean isPairing() {
        return pairing.isOpen(SystemClock.elapsedRealtime());
    }

    @Override
    public boolean pair(String mac, String secret, String macName) {
        if (!pairing.accept(secret, SystemClock.elapsedRealtime())) {
            return false;
        }
        macs.add(mac, macName);
        return true;
    }

    @Override
    public String name() {
        return Build.MODEL;
    }

    private static final class Advertisement implements NsdManager.RegistrationListener {
        @Override
        public void onServiceRegistered(NsdServiceInfo service) {
            Log.i(TAG, "Advertising on Wi-Fi");
        }

        @Override
        public void onRegistrationFailed(NsdServiceInfo service, int error) {
            Log.e(TAG, "Couldn't advertise: " + error);
        }

        @Override
        public void onServiceUnregistered(NsdServiceInfo service) {
        }

        @Override
        public void onUnregistrationFailed(NsdServiceInfo service, int error) {
            Log.w(TAG, "Couldn't stop advertising: " + error);
        }
    }
}
