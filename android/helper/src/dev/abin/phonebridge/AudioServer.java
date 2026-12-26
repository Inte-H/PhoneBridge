package dev.abin.phonebridge;

import android.media.AudioManager;
import android.media.AudioRecord;
import android.media.AudioTrack;
import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.os.SystemClock;

import java.io.BufferedOutputStream;
import java.io.Closeable;
import java.io.FileDescriptor;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.lang.reflect.InvocationTargetException;
import java.nio.charset.StandardCharsets;
import java.util.Set;

/**
 * Serves call audio to the Mac over an abstract local socket, reached through
 * {@code adb forward} (USB, Wi-Fi, the phone's hotspot or a VPN alike).
 *
 * The Mac may connect before a call is live, for instance while the phone is
 * still ringing. A watcher follows the phone's audio mode and opens the
 * call's audio only while a call is in progress, telling the Mac with CALL
 * frames, so audio is ready the moment the call connects.
 */
final class AudioServer {
    /** The Mac connects right after READY; give up if it never does. */
    private static final long ACCEPT_TIMEOUT_MS = 20_000;
    private static final long MODE_POLL_MS = 100;
    /** AudioManager.MODE_CALL_SCREENING and MODE_CALL_REDIRECT (API 30 / 33). */
    private static final int MODE_CALL_SCREENING = 4;
    private static final int MODE_CALL_REDIRECT = 5;

    private static volatile boolean accepted;

    private AudioServer() {
    }

    static void serve(String socketName, int prebufferMs, Set<DeviceMute.Part> mutes) throws Exception {
        LocalServerSocket server = new LocalServerSocket(socketName);
        exitUnlessConnectedWithin(ACCEPT_TIMEOUT_MS);
        System.out.println("READY " + Protocol.VERSION);
        System.out.flush();
        LocalSocket client = server.accept();
        accepted = true;
        server.close();

        try {
            run(new Protocol.Channel(client.getInputStream(), client.getOutputStream()), prebufferMs, mutes);
        } finally {
            client.close();
        }
    }

    static void serveStdio(int prebufferMs, Set<DeviceMute.Part> mutes) throws Exception {
        run(new Protocol.Channel(new FileInputStream(FileDescriptor.in),
                new BufferedOutputStream(new FileOutputStream(FileDescriptor.out))), prebufferMs, mutes);
    }

    private static void run(Protocol.Channel channel, int prebufferMs, Set<DeviceMute.Part> mutes) throws Exception {
        channel.sendText(Protocol.HELLO, "PhoneBridge " + Protocol.VERSION + " "
                + Protocol.SAMPLE_RATE + " " + Protocol.FRAME_MS);
        // A helper killed together with its guard may have left the phone muted. If the mutes
        // are another Mac's instead, its helper sets them again within DeviceMute.REFRESH_MS.
        DeviceMute.liftAll();
        CallWatcher watcher = new CallWatcher(channel, prebufferMs, mutes);
        PhoneCalls calls = startPhoneCalls(channel);
        try {
            watcher.start();
            receiveFromMac(channel, watcher);
        } finally {
            if (calls != null) {
                calls.stop();
            }
            watcher.stop();
        }
    }

    /** Call reports are extra: without them, call audio still works. */
    private static PhoneCalls startPhoneCalls(Protocol.Channel channel) {
        try {
            PhoneCalls calls = new PhoneCalls(text -> channel.sendText(Protocol.PHONE, text));
            calls.start();
            return calls;
        } catch (Exception error) {
            sendQuietly(channel, Protocol.ERROR, "calls: " + describe(error));
            return null;
        }
    }

    /** Hands the Mac's microphone to the live call, until the Mac disconnects or quits. */
    private static void receiveFromMac(Protocol.Channel channel, CallWatcher watcher) throws IOException {
        while (true) {
            Protocol.Frame frame = channel.receive();
            if (frame == null || frame.type == Protocol.QUIT) {
                return;
            }
            if (frame.type == Protocol.UPLINK) {
                watcher.uplink(frame.payload);
            } else if (frame.type == Protocol.STATUS) {
                // Asked rather than sent on a timer, which would stop while the phone sleeps.
                channel.sendText(Protocol.STATUS, "alive");
            } else if (frame.type == Protocol.COMMAND) {
                String command = new String(frame.payload, StandardCharsets.UTF_8);
                try {
                    CallControl.run(command);
                } catch (Exception error) {
                    sendQuietly(channel, Protocol.ERROR, "command: " + describe(error));
                }
            }
        }
    }

    private static void exitUnlessConnectedWithin(long timeoutMs) {
        Thread watchdog = new Thread(() -> {
            try {
                Thread.sleep(timeoutMs);
            } catch (InterruptedException ignored) {
                return;
            }
            if (!accepted) {
                System.out.println("ERROR the Mac didn't connect within " + timeoutMs / 1000 + " s");
                System.exit(2);
            }
        }, "accept-watchdog");
        watchdog.setDaemon(true);
        watchdog.start();
    }

    static String describe(Throwable error) {
        Throwable cause = error instanceof InvocationTargetException && error.getCause() != null
                ? error.getCause() : error;
        String message = cause.getMessage();
        return message == null ? cause.getClass().getSimpleName() : message;
    }

    static boolean isCallMode(int mode) {
        return mode == AudioManager.MODE_IN_CALL || mode == MODE_CALL_SCREENING || mode == MODE_CALL_REDIRECT;
    }

    /** Opens the call's audio when a call starts and closes it when it ends. */
    private static final class CallWatcher implements Runnable {
        private final Protocol.Channel channel;
        private final int prebufferMs;
        private final Set<DeviceMute.Part> mutes;
        private volatile boolean running = true;
        private volatile LiveCall live;
        private Thread thread;

        CallWatcher(Protocol.Channel channel, int prebufferMs, Set<DeviceMute.Part> mutes) {
            this.channel = channel;
            this.prebufferMs = prebufferMs;
            this.mutes = mutes;
        }

        void start() {
            thread = new Thread(this, "call-watcher");
            thread.start();
        }

        void uplink(byte[] pcm) {
            LiveCall current = live;
            if (current != null) {
                current.uplink(pcm);
            }
        }

        @Override
        public void run() {
            try {
                AudioManager audio = ShellRuntime.install().getSystemService(AudioManager.class);
                while (running) {
                    boolean inCall = isCallMode(audio.getMode());
                    if (inCall && live == null) {
                        live = LiveCall.open(channel, prebufferMs, mutes);
                        channel.sendText(Protocol.CALL, "1");
                    } else if (!inCall && live != null) {
                        closeLive();
                        channel.sendText(Protocol.CALL, "0");
                    } else if (live != null) {
                        live.mutes.follow(SystemClock.elapsedRealtime());
                    }
                    Thread.sleep(MODE_POLL_MS);
                }
            } catch (InterruptedException stopping) {
                Thread.currentThread().interrupt();
            } catch (Exception error) {
                try {
                    channel.sendText(Protocol.ERROR, "watcher: " + describe(error));
                } catch (IOException macGone) {
                    System.out.println("ERROR watcher: " + describe(error));
                }
            } finally {
                closeLive();
            }
        }

        void stop() {
            running = false;
            if (thread != null) {
                thread.interrupt();
                try {
                    thread.join(2000);
                } catch (InterruptedException ignored) {
                    Thread.currentThread().interrupt();
                }
            }
        }

        private void closeLive() {
            LiveCall current = live;
            live = null;
            if (current != null) {
                current.close();
            }
        }
    }

    /** One live call: the caller's voice out, the Mac's microphone in. */
    private static final class LiveCall {
        private final Protocol.Channel channel;
        private final Downlink downlink;
        private final int prefillFrames;
        private final int bufferBytes;
        private final PhoneMutes mutes;
        private final UplinkRecovery recovery = new UplinkRecovery();
        private AudioTrack track;
        private long frames;
        private boolean closed;

        private LiveCall(Protocol.Channel channel, int prebufferMs, Set<DeviceMute.Part> muted) {
            this.channel = channel;
            this.mutes = new PhoneMutes(new MutedPhone(channel), muted);
            this.downlink = new Downlink(channel, mutes);
            this.prefillFrames = Math.max(1, prebufferMs / Protocol.FRAME_MS);
            this.bufferBytes = Math.max(Protocol.FRAME_BYTES * 6, prefillFrames * Protocol.FRAME_BYTES * 2);
            try {
                track = CallAudio.openUplink(bufferBytes);
            } catch (Exception error) {
                recovery.unsupported();
                sendQuietly(channel, Protocol.ERROR, "uplink: " + describe(error));
            }
        }

        static LiveCall open(Protocol.Channel channel, int prebufferMs, Set<DeviceMute.Part> mutes) {
            LiveCall call = new LiveCall(channel, prebufferMs, mutes);
            call.downlink.start();
            return call;
        }

        synchronized void uplink(byte[] pcm) {
            if (closed || (track == null && !reopen())) {
                return;
            }
            // 16-bit samples: a stray odd byte would shift every later sample.
            int written = track.write(pcm, 0, pcm.length & ~1);
            if (written < 0) {
                track.release();
                track = null;
                recovery.dropped(SystemClock.elapsedRealtime());
                if (recovery.firstReport()) {
                    sendQuietly(channel, Protocol.STATUS, "uplink: dropped " + written);
                }
                return;
            }
            mutes.heardMac(SystemClock.elapsedRealtime());
            frames++;
            if (frames == prefillFrames) {
                track.play();
            }
        }

        /** Opens the uplink again after the phone dropped it; false until it's time, or if that fails. */
        private boolean reopen() {
            long now = SystemClock.elapsedRealtime();
            if (!recovery.shouldReopen(now)) {
                return false;
            }
            try {
                track = CallAudio.openUplink(bufferBytes);
                frames = 0;
                return true;
            } catch (Exception error) {
                recovery.reopenFailed(now);
                if (recovery.firstReport()) {
                    sendQuietly(channel, Protocol.STATUS, "uplink: reopen failed " + describe(error));
                }
                return false;
            }
        }

        synchronized void close() {
            closed = true;
            downlink.stop();
            if (track != null) {
                track.release();
                track = null;
            }
            try {
                mutes.close();
            } catch (IOException error) {
                System.out.println("ERROR unmuting the phone: " + describe(error));
            }
        }
    }

    private static final class MutedPhone implements PhoneMutes.Phone {
        private final Protocol.Channel channel;

        MutedPhone(Protocol.Channel channel) {
            this.channel = channel;
        }

        @Override
        public void apply(DeviceMute.Part part, boolean muted) throws Exception {
            DeviceMute.apply(part, muted);
        }

        @Override
        public Closeable guard() throws IOException {
            return new MuteGuard(MuteGuard.LIFT);
        }

        @Override
        public void refused(DeviceMute.Part part, Exception error) {
            sendQuietly(channel, Protocol.ERROR, part.problem + describe(error));
        }
    }

    private static void sendQuietly(Protocol.Channel channel, int type, String text) {
        try {
            channel.sendText(type, text);
        } catch (IOException macGone) {
            System.out.println("ERROR " + text);
        }
    }

    /** Captures the caller's voice and sends it to the Mac. */
    private static final class Downlink implements Runnable {
        private final Protocol.Channel channel;
        private final PhoneMutes mutes;
        private volatile boolean running = true;
        private volatile AudioRecord record;
        private Thread thread;

        Downlink(Protocol.Channel channel, PhoneMutes mutes) {
            this.channel = channel;
            this.mutes = mutes;
        }

        void start() {
            thread = new Thread(this, "downlink");
            thread.start();
        }

        @Override
        public void run() {
            try {
                record = CallAudio.openDownlink();
                record.startRecording();
                if (record.getRecordingState() != AudioRecord.RECORDSTATE_RECORDING) {
                    throw new IllegalStateException("capturing the call didn't start");
                }
                byte[] frame = new byte[Protocol.FRAME_BYTES];
                while (running) {
                    int read = record.read(frame, 0, frame.length);
                    if (read < 0) {
                        throw new IllegalStateException("capture stopped (" + read + ")");
                    }
                    if (read > 0) {
                        channel.send(Protocol.DOWNLINK, frame, read);
                        mutes.sentToMac(SystemClock.elapsedRealtime(), frame, read);
                    }
                }
            } catch (Exception error) {
                if (running) {
                    sendQuietly(channel, Protocol.ERROR, "downlink: " + describe(error));
                }
            } finally {
                AudioRecord current = record;
                if (current != null) {
                    current.release();
                }
            }
        }

        void stop() {
            running = false;
            AudioRecord current = record;
            if (current != null && current.getRecordingState() == AudioRecord.RECORDSTATE_RECORDING) {
                current.stop();
            }
            if (thread != null) {
                try {
                    thread.join(1000);
                } catch (InterruptedException ignored) {
                    Thread.currentThread().interrupt();
                }
            }
        }
    }
}
