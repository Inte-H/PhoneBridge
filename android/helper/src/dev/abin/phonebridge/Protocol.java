package dev.abin.phonebridge;

import java.io.DataInputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;

/**
 * Frames exchanged with the Mac over one socket:
 * {@code type (1 byte) | length (2 bytes, little-endian) | payload}.
 * Audio is 16 kHz mono 16-bit little-endian PCM in 20 ms frames.
 */
final class Protocol {
    static final int VERSION = 1;
    static final int SAMPLE_RATE = 16000;
    static final int FRAME_MS = 20;
    static final int FRAME_BYTES = SAMPLE_RATE / 1000 * FRAME_MS * 2;
    static final int MAX_PAYLOAD = 0xFFFF;

    /** Phone to Mac: "PhoneBridge VERSION SAMPLE_RATE FRAME_MS". */
    static final int HELLO = 'H';
    /** Phone to Mac: the caller's voice. */
    static final int DOWNLINK = 'D';
    /** Mac to phone: the Mac microphone, played into the call. */
    static final int UPLINK = 'U';
    /** Phone to Mac: something stopped working, as text. */
    static final int ERROR = 'E';
    /** Phone to Mac: progress, as text. Mac to phone: asks for one, to see that the phone is still there. */
    static final int STATUS = 'S';
    /** Phone to Mac: "1" when a call's audio is live, "0" when it ends. */
    static final int CALL = 'C';
    /** Phone to Mac: the calls, as "setup=… active=… held=… [number=…]" (see CallIndicators). */
    static final int PHONE = 'P';
    /** Mac to phone: "dial NUMBER", "answer" or "end", for when Bluetooth isn't connected. */
    static final int COMMAND = 'K';
    /** Mac to phone: stop. */
    static final int QUIT = 'Q';

    private Protocol() {
    }

    static final class Frame {
        final int type;
        final byte[] payload;

        Frame(int type, byte[] payload) {
            this.type = type;
            this.payload = payload;
        }
    }

    /** Thread-safe sending side plus a single-reader receiving side. */
    static final class Channel {
        private final DataInputStream in;
        private final OutputStream out;

        Channel(InputStream in, OutputStream out) {
            this.in = new DataInputStream(in);
            this.out = out;
        }

        synchronized void send(int type, byte[] payload, int length) throws IOException {
            if (length > MAX_PAYLOAD) {
                throw new IllegalArgumentException("payload too long: " + length);
            }
            byte[] header = {(byte) type, (byte) (length & 0xFF), (byte) ((length >> 8) & 0xFF)};
            out.write(header);
            out.write(payload, 0, length);
            out.flush();
        }

        void sendText(int type, String text) throws IOException {
            byte[] bytes = text.getBytes(StandardCharsets.UTF_8);
            send(type, bytes, Math.min(bytes.length, MAX_PAYLOAD));
        }

        /** Returns null once the Mac has closed the connection. */
        Frame receive() throws IOException {
            int type = in.read();
            if (type < 0) {
                return null;
            }
            try {
                int low = in.readUnsignedByte();
                int high = in.readUnsignedByte();
                byte[] payload = new byte[low | (high << 8)];
                in.readFully(payload);
                return new Frame(type, payload);
            } catch (EOFException closedMidFrame) {
                return null;
            }
        }
    }
}
