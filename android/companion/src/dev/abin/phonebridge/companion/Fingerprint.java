package dev.abin.phonebridge.companion;

import java.security.GeneralSecurityException;
import java.security.MessageDigest;
import java.security.cert.Certificate;

/** A certificate's SHA-256, in base32 (RFC 4648), which is easy to read out and type. */
final class Fingerprint {
    private static final String ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

    private Fingerprint() {
    }

    static String of(Certificate certificate) throws GeneralSecurityException {
        return base32(MessageDigest.getInstance("SHA-256").digest(certificate.getEncoded()));
    }

    static String base32(byte[] bytes) {
        StringBuilder text = new StringBuilder();
        int buffer = 0;
        int bits = 0;
        for (byte value : bytes) {
            buffer = (buffer << 8) | (value & 0xFF);
            bits += 8;
            while (bits >= 5) {
                bits -= 5;
                text.append(ALPHABET.charAt((buffer >> bits) & 31));
            }
        }
        if (bits > 0) {
            text.append(ALPHABET.charAt((buffer << (5 - bits)) & 31));
        }
        return text.toString();
    }
}
