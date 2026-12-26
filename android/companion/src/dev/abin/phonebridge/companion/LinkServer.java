package dev.abin.phonebridge.companion;

import java.io.ByteArrayOutputStream;
import java.io.Closeable;
import java.io.DataInputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.cert.CertificateException;
import java.security.cert.X509Certificate;
import java.util.Arrays;
import java.util.HashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.Executors;
import java.util.concurrent.Future;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;

import javax.net.ssl.KeyManager;
import javax.net.ssl.SSLContext;
import javax.net.ssl.SSLServerSocket;
import javax.net.ssl.SSLSocket;
import javax.net.ssl.TrustManager;
import javax.net.ssl.X509TrustManager;

/**
 * Lets paired Macs reach the call-audio helper over TLS 1.3, with a
 * certificate on both sides. A Mac that isn't paired is refused during the
 * handshake, except while a pairing code is open; then it can only pair.
 *
 * <p>The Mac sends one request frame ({@code 'R'}), in the helper's framing:
 * {@code pair SECRET NAME}, {@code info}, or
 * {@code serve PREBUFFER_MS [mute-mic] [mute-sound]}.
 * After {@code serve}, the helper's own frames flow both ways.
 */
final class LinkServer implements Closeable {
    static final int REQUEST = 'R';
    /** The answer to {@code pair} (this phone's name) and {@code info}. */
    static final int ANSWER = 'A';
    static final int ERROR = 'E';
    private static final int MAX_REQUEST = 512;
    private static final int MAX_NAME = 64;
    private static final int MAX_PREBUFFER_MS = 1_000;
    private static final List<String> HELPER_OPTIONS = Arrays.asList("mute-mic", "mute-sound");
    private static final int REQUEST_TIMEOUT_MS = 10_000;
    /** The Mac says something at least every ten seconds; one that left without a word is let go. */
    private static final int SILENCE_LIMIT_MS = 45_000;
    /** Connections that haven't shown a paired certificate yet. */
    static final int MAX_STRANGERS = 32;
    private static final long HELPER_EXIT_MS = 3_000;

    interface Phone {
        boolean isPaired(String fingerprint);

        boolean isPairing();

        /** Remembers the Mac if the secret is right. */
        boolean pair(String fingerprint, String secret, String macName);

        String name();

        Process startHelper(String arguments) throws IOException;
    }

    private final Phone phone;
    private final SSLServerSocket server;
    /** Oldest first. */
    private final Set<Socket> strangers = new LinkedHashSet<>();
    private final ScheduledExecutorService deadlines = Executors.newSingleThreadScheduledExecutor();
    /** One per Mac: a Mac that reconnects takes over from its old connection. */
    private final Map<String, Session> sessions = new HashMap<>();
    private volatile boolean closed;

    LinkServer(Phone phone, KeyManager[] keys, InetSocketAddress address)
            throws IOException, GeneralSecurityException {
        this.phone = phone;
        SSLContext context = SSLContext.getInstance("TLSv1.3");
        context.init(keys, new TrustManager[] {new PairedOnly()}, null);
        server = (SSLServerSocket) context.getServerSocketFactory().createServerSocket();
        server.setEnabledProtocols(new String[] {"TLSv1.3"});
        server.setNeedClientAuth(true);
        server.setReuseAddress(true);
        server.bind(address);
        Thread thread = new Thread(this::accept, "link-server");
        thread.start();
    }

    int port() {
        return server.getLocalPort();
    }

    private void accept() {
        while (!closed) {
            Socket socket;
            try {
                socket = server.accept();
            } catch (IOException error) {
                if (server.isClosed()) {
                    return;
                }
                // Out of file descriptors, say: worth another try, but not at full speed.
                pause();
                continue;
            }
            admit(socket);
            new Thread(() -> serve((SSLSocket) socket), "link").start();
        }
    }

    /** Makes room by closing the oldest: refusing newcomers would let silent ones lock paired Macs out. */
    private void admit(Socket socket) {
        Socket oldest = null;
        synchronized (strangers) {
            if (strangers.size() >= MAX_STRANGERS) {
                oldest = strangers.iterator().next();
                strangers.remove(oldest);
            }
            strangers.add(socket);
        }
        if (oldest != null) {
            closeQuietly(oldest);
        }
    }

    /** False if the connection was closed to make room; once this returns true it can't be. */
    private boolean leaveStrangers(Socket socket) {
        synchronized (strangers) {
            return strangers.remove(socket);
        }
    }

    private static void pause() {
        try {
            Thread.sleep(200);
        } catch (InterruptedException stopping) {
            Thread.currentThread().interrupt();
        }
    }

    private void serve(SSLSocket socket) {
        Future<?> deadline = null;
        try {
            // For all of it together: the socket's own timeout starts over with every byte.
            deadline = deadlines.schedule(() -> closeQuietly(socket), REQUEST_TIMEOUT_MS, TimeUnit.MILLISECONDS);
            socket.setSoTimeout(REQUEST_TIMEOUT_MS);
            socket.setTcpNoDelay(true);
            socket.setKeepAlive(true);
            socket.startHandshake();
            String mac = Fingerprint.of(socket.getSession().getPeerCertificates()[0]);
            String request = readRequest(socket.getInputStream());
            boolean pairing = request.startsWith("pair ");
            // The handshake also lets strangers in while a pairing code is open.
            if (!pairing && !phone.isPaired(mac)) {
                send(socket.getOutputStream(), ERROR, "not paired");
                return;
            }
            if (!leaveStrangers(socket)) {
                return;
            }
            deadline.cancel(false);
            if (pairing) {
                pair(socket.getOutputStream(), mac, request.substring(5));
                return;
            }
            if (request.equals("info")) {
                info(socket.getOutputStream());
            } else if (request.startsWith("serve ")) {
                socket.setSoTimeout(SILENCE_LIMIT_MS);
                carry(socket, mac, helperArguments(request));
            } else {
                send(socket.getOutputStream(), ERROR, "unknown request");
            }
        } catch (IOException | GeneralSecurityException | IllegalArgumentException
                | RejectedExecutionException refused) {
            // A stranger, a scanner or a Mac that left: nothing to tell anyone.
        } finally {
            if (deadline != null) {
                deadline.cancel(false);
            }
            closeQuietly(socket);
            leaveStrangers(socket);
        }
    }

    private void pair(OutputStream out, String mac, String request) throws IOException {
        int space = request.indexOf(' ');
        String secret = space < 0 ? request : request.substring(0, space);
        String name = space < 0 ? "" : request.substring(space + 1).replaceAll("\\p{Cntrl}", "").trim();
        if (name.isEmpty()) {
            name = "Mac";
        }
        if (phone.pair(mac, secret, name.substring(0, Math.min(name.length(), MAX_NAME)))) {
            send(out, ANSWER, phone.name());
        } else {
            send(out, ERROR, "wrong code");
        }
    }

    private void info(OutputStream out) throws IOException {
        Process helper = phone.startHelper("info");
        try {
            helper.getOutputStream().close();
            ByteArrayOutputStream text = new ByteArrayOutputStream();
            copy(helper.getInputStream(), text);
            send(out, ANSWER, new String(text.toByteArray(), StandardCharsets.UTF_8));
        } finally {
            helper.destroy();
        }
    }

    /** Rebuilt from its parts, since it ends up in a root shell's command line. */
    static String helperArguments(String request) {
        List<String> parts = Arrays.asList(request.split(" "));
        int prebufferMs = parts.size() > 1 ? Integer.parseInt(parts.get(1)) : -1;
        if (prebufferMs < 0 || prebufferMs > MAX_PREBUFFER_MS) {
            throw new IllegalArgumentException("bad request");
        }
        StringBuilder arguments = new StringBuilder("serve-stdio ").append(prebufferMs);
        for (String option : parts.subList(2, parts.size())) {
            if (!HELPER_OPTIONS.contains(option)) {
                throw new IllegalArgumentException("bad request");
            }
            arguments.append(' ').append(option);
        }
        return arguments.toString();
    }

    private void carry(SSLSocket socket, String mac, String arguments) throws IOException {
        Session session = new Session(socket);
        Session previous;
        synchronized (sessions) {
            previous = closed ? null : sessions.put(mac, session);
        }
        try {
            if (previous != null) {
                previous.end();
            }
            // Unpaired or stopped since the check above: end() can't have seen this one.
            if (closed || !phone.isPaired(mac)) {
                return;
            }
            session.run(phone.startHelper(arguments));
        } catch (IOException noHelper) {
            send(socket.getOutputStream(), ERROR, "no root");
        } finally {
            session.finished.countDown();
            synchronized (sessions) {
                sessions.remove(mac, session);
            }
        }
    }

    void disconnect(String mac) {
        Session session;
        synchronized (sessions) {
            session = sessions.get(mac);
        }
        if (session != null) {
            closeQuietly(session.socket);
        }
    }

    @Override
    public void close() {
        closed = true;
        closeQuietly(server);
        // Those already scheduled still run, and close their sockets.
        deadlines.shutdown();
        Session[] open;
        synchronized (sessions) {
            open = sessions.values().toArray(new Session[0]);
        }
        for (Session session : open) {
            closeQuietly(session.socket);
        }
    }

    /** One Mac's connection joined to one helper process. */
    private static final class Session {
        private final SSLSocket socket;
        private final CountDownLatch finished = new CountDownLatch(1);

        Session(SSLSocket socket) {
            this.socket = socket;
        }

        void run(Process helper) {
            Thread toMac = new Thread(() -> {
                try {
                    copy(helper.getInputStream(), socket.getOutputStream());
                } catch (IOException macGone) {
                    // Closing the socket below also ends the other direction.
                }
                closeQuietly(socket);
            }, "link-to-mac");
            toMac.start();
            try {
                copy(socket.getInputStream(), helper.getOutputStream());
            } catch (IOException ended) {
            }
            // The helper gives the phone's microphone and sound back and exits when its input closes.
            closeQuietly(helper.getOutputStream());
            closeQuietly(socket);
            try {
                helper.waitFor(HELPER_EXIT_MS, TimeUnit.MILLISECONDS);
            } catch (InterruptedException stopping) {
                Thread.currentThread().interrupt();
            }
            helper.destroy();
        }

        /** Waits for the old helper, which would otherwise unmute what the new one muted. */
        void end() {
            closeQuietly(socket);
            try {
                finished.await(HELPER_EXIT_MS + 1_000, TimeUnit.MILLISECONDS);
            } catch (InterruptedException stopping) {
                Thread.currentThread().interrupt();
            }
        }
    }

    private final class PairedOnly implements X509TrustManager {
        @Override
        public void checkClientTrusted(X509Certificate[] chain, String authType) throws CertificateException {
            try {
                if (phone.isPaired(Fingerprint.of(chain[0])) || phone.isPairing()) {
                    return;
                }
            } catch (GeneralSecurityException unreadable) {
                throw new CertificateException(unreadable);
            }
            throw new CertificateException("not paired");
        }

        @Override
        public void checkServerTrusted(X509Certificate[] chain, String authType) throws CertificateException {
            throw new CertificateException("this side is the server");
        }

        @Override
        public X509Certificate[] getAcceptedIssuers() {
            return new X509Certificate[0];
        }
    }

    private static void copy(InputStream from, OutputStream to) throws IOException {
        byte[] buffer = new byte[8192];
        int read;
        while ((read = from.read(buffer)) >= 0) {
            to.write(buffer, 0, read);
            to.flush();
        }
    }

    private static String readRequest(InputStream raw) throws IOException {
        DataInputStream in = new DataInputStream(raw);
        int type = in.read();
        if (type != REQUEST) {
            throw new EOFException("no request");
        }
        int length = in.readUnsignedByte() | in.readUnsignedByte() << 8;
        if (length > MAX_REQUEST) {
            throw new IOException("request too long");
        }
        byte[] text = new byte[length];
        in.readFully(text);
        return new String(text, StandardCharsets.UTF_8);
    }

    private static void send(OutputStream out, int type, String text) throws IOException {
        byte[] payload = text.getBytes(StandardCharsets.UTF_8);
        byte[] frame = new byte[payload.length + 3];
        frame[0] = (byte) type;
        frame[1] = (byte) payload.length;
        frame[2] = (byte) (payload.length >> 8);
        System.arraycopy(payload, 0, frame, 3, payload.length);
        out.write(frame);
        out.flush();
    }

    private static void closeQuietly(Closeable closeable) {
        try {
            closeable.close();
        } catch (IOException alreadyGone) {
            // Nothing left to close.
        }
    }
}
