package dev.abin.phonebridge.companion;

import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.net.SocketTimeoutException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.security.KeyStore;
import java.security.cert.X509Certificate;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;

import javax.net.ssl.KeyManager;
import javax.net.ssl.KeyManagerFactory;
import javax.net.ssl.SSLContext;
import javax.net.ssl.SSLSocket;
import javax.net.ssl.TrustManager;
import javax.net.ssl.X509TrustManager;

/** Runs with scripts/build-android-companion.sh, on the Mac's own JDK. */
public final class LinkServerTest {
    private static final char[] PASSWORD = "password".toCharArray();
    private static int passed;

    private LinkServerTest() {
    }

    public static void main(String[] args) throws Exception {
        KeyStore phoneKey = key("phone");
        KeyStore macKey = key("mac");
        KeyStore strangerKey = key("stranger");
        String mac = Fingerprint.of(macKey.getCertificate("key"));
        String stranger = Fingerprint.of(strangerKey.getCertificate("key"));
        FakePhone phone = new FakePhone();
        phone.paired.add(mac);
        try (LinkServer server = new LinkServer(phone, managers(phoneKey),
                new InetSocketAddress(InetAddress.getLoopbackAddress(), 0))) {
            int port = server.port();

            check(ask(port, macKey, "serve 100 mute-mic mute-sound", "hello").equals("hello"), "carries a paired Mac's frames");
            check(phone.started.equals("serve-stdio 100 mute-mic mute-sound"), "starts the helper as asked");
            check(ask(port, macKey, "info", "").startsWith("A"), "tells a paired Mac about the phone");

            phone.started = null;
            check(refused(port, strangerKey, "serve 100"), "refuses a Mac that isn't paired");
            check(refused(port, null, "serve 100"), "refuses a client without a certificate");
            check(refused(port, strangerKey, "pair SECRET Mallory"), "refuses pairing while no code is open");

            phone.pairing = true;
            check(ask(port, strangerKey, "serve 100", "").contains("not paired"), "an open code only lets a Mac pair");
            check(ask(port, strangerKey, "info", "").contains("not paired"), "and tells it nothing");
            check(phone.started == null, "no helper ran for a stranger");
            check(ask(port, strangerKey, "pair WRONG Mac", "").contains("wrong code"), "a wrong code doesn't pair");
            check(!phone.paired.contains(stranger), "and isn't remembered");
            check(ask(port, strangerKey, "pair SECRET My Mac", "").endsWith("Test phone"), "the right code pairs");
            phone.pairing = false;
            check(ask(port, strangerKey, "serve 100", "hi").equals("hi"), "a newly paired Mac connects");
            phone.paired.remove(stranger);
            check(refused(port, strangerKey, "serve 100"), "a removed one doesn't");

            phone.started = null;
            for (String bad : new String[] {"serve 100;id", "serve 100 mute-mic;id", "serve -1", "serve 5000",
                    "serve 100 other", "serve 100 mute-mic more", "serve 100 mute-sound;id", "id"}) {
                ask(port, macKey, bad, "");
                check(phone.started == null, "never runs: " + bad);
            }

            Socket[] silent = new Socket[LinkServer.MAX_STRANGERS];
            for (int i = 0; i < silent.length; i++) {
                silent[i] = new Socket(InetAddress.getLoopbackAddress(), port);
            }
            Thread.sleep(300);
            check(ask(port, macKey, "serve 100", "in").equals("in"), "silent connections can't keep a paired Mac out");
            check(ended(silent[0]) && !ended(silent[silent.length - 1]), "only the oldest made room");
            for (Socket socket : silent) {
                socket.close();
            }

            try (SSLSocket first = connect(port, macKey)) {
                request(first, "serve 100");
                first.getOutputStream().write('x');
                check(first.getInputStream().read() == 'x', "a first connection works");
                check(ask(port, macKey, "serve 100", "again").equals("again"), "a second takes over");
                check(ended(first), "and ends the first");
            }
            try (SSLSocket open = connect(port, macKey)) {
                request(open, "serve 100");
                open.getOutputStream().write('x');
                open.getInputStream().read();
                server.disconnect(mac);
                check(ended(open), "removing a Mac ends its connection");
            }
        }
        System.out.println("LinkServerTest: " + passed + " passed");
        System.exit(0);
    }

    private static String ask(int port, KeyStore key, String request, String more) throws Exception {
        try (SSLSocket socket = connect(port, key)) {
            request(socket, request);
            byte[] text = more.getBytes(StandardCharsets.UTF_8);
            socket.getOutputStream().write(text);
            InputStream in = socket.getInputStream();
            byte[] answer = text.length > 0 ? in.readNBytes(text.length) : in.readAllBytes();
            return new String(answer, StandardCharsets.UTF_8);
        }
    }

    private static boolean refused(int port, KeyStore key, String request) throws Exception {
        try {
            return ask(port, key, request, "").isEmpty();
        } catch (IOException refused) {
            return true;
        }
    }

    private static boolean ended(Socket socket) {
        try {
            // Well before the server's own deadline; a goodbye may come first.
            socket.setSoTimeout(3_000);
            socket.getInputStream().readAllBytes();
            return true;
        } catch (SocketTimeoutException open) {
            return false;
        } catch (IOException closed) {
            return true;
        }
    }

    private static void request(SSLSocket socket, String text) throws IOException {
        byte[] frame = ("R\0\0" + text).getBytes(StandardCharsets.UTF_8);
        frame[1] = (byte) text.length();
        socket.getOutputStream().write(frame);
    }

    private static SSLSocket connect(int port, KeyStore key) throws Exception {
        SSLContext context = SSLContext.getInstance("TLSv1.3");
        context.init(key == null ? null : managers(key), new TrustManager[] {new AnyPhone()}, null);
        SSLSocket socket = (SSLSocket) context.getSocketFactory()
                .createSocket(InetAddress.getLoopbackAddress(), port);
        socket.setSoTimeout(8_000);
        return socket;
    }

    private static KeyManager[] managers(KeyStore key) throws Exception {
        KeyManagerFactory factory = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm());
        factory.init(key, PASSWORD);
        return factory.getKeyManagers();
    }

    private static KeyStore key(String name) throws Exception {
        File file = new File(Files.createTempDirectory("phonebridge-test").toFile(), "key.p12");
        Process keytool = new ProcessBuilder(System.getProperty("java.home") + "/bin/keytool", "-genkeypair",
                "-keystore", file.getPath(), "-storetype", "PKCS12", "-storepass", new String(PASSWORD),
                "-alias", "key", "-keyalg", "EC", "-groupname", "secp256r1", "-dname", "CN=" + name)
                .inheritIO().start();
        if (keytool.waitFor() != 0) {
            throw new IOException("keytool failed");
        }
        KeyStore store = KeyStore.getInstance("PKCS12");
        try (FileInputStream in = new FileInputStream(file)) {
            store.load(in, PASSWORD);
        }
        Files.delete(file.toPath());
        Files.delete(file.getParentFile().toPath());
        return store;
    }

    private static void check(boolean holds, String what) {
        if (!holds) {
            throw new AssertionError(what);
        }
        passed++;
    }

    private static final class FakePhone implements LinkServer.Phone {
        final Set<String> paired = ConcurrentHashMap.newKeySet();
        volatile boolean pairing;
        volatile String started;

        @Override
        public boolean isPaired(String fingerprint) {
            return paired.contains(fingerprint);
        }

        @Override
        public boolean isPairing() {
            return pairing;
        }

        @Override
        public boolean pair(String fingerprint, String secret, String macName) {
            return secret.equals("SECRET") && macName.equals("My Mac") && paired.add(fingerprint);
        }

        @Override
        public String name() {
            return "Test phone";
        }

        @Override
        public Process startHelper(String arguments) throws IOException {
            started = arguments;
            return new ProcessBuilder("cat").start();
        }
    }

    private static final class AnyPhone implements X509TrustManager {
        @Override
        public void checkClientTrusted(X509Certificate[] chain, String authType) {
        }

        @Override
        public void checkServerTrusted(X509Certificate[] chain, String authType) {
        }

        @Override
        public X509Certificate[] getAcceptedIssuers() {
            return new X509Certificate[0];
        }
    }
}
