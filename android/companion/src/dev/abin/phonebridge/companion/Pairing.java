package dev.abin.phonebridge.companion;

import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.SecureRandom;

/**
 * The code that pairs a Mac: the start of this phone's certificate
 * fingerprint, then a one-time secret. The Mac checks the first part before it
 * sends the second, so only this phone ever sees the secret, and the secret
 * tells the phone that its owner typed the code (kubeadm join works alike).
 */
final class Pairing {
    /** 100 bits: too many to forge a certificate that matches. */
    static final int FINGERPRINT_CHARS = 20;
    static final int SECRET_BYTES = 5;
    static final long OPEN_MS = 180_000;
    private static final int MAX_TRIES = 5;

    private final SecureRandom random = new SecureRandom();
    private String secret;
    private long closesAt;
    private int triesLeft;

    synchronized void open(long now) {
        byte[] bytes = new byte[SECRET_BYTES];
        random.nextBytes(bytes);
        secret = Fingerprint.base32(bytes);
        closesAt = now + OPEN_MS;
        triesLeft = MAX_TRIES;
    }

    synchronized void close() {
        secret = null;
    }

    synchronized boolean isOpen(long now) {
        if (secret != null && now >= closesAt) {
            secret = null;
        }
        return secret != null;
    }

    /** The code to type on the Mac, in groups of four, or null when none is open. */
    synchronized String code(String fingerprint, long now) {
        if (!isOpen(now)) {
            return null;
        }
        return (fingerprint.substring(0, FINGERPRINT_CHARS) + secret).replaceAll("(.{4})(?!$)", "$1-");
    }

    synchronized boolean accept(String offered, long now) {
        if (!isOpen(now)) {
            return false;
        }
        boolean matches = MessageDigest.isEqual(
                offered.getBytes(StandardCharsets.UTF_8), secret.getBytes(StandardCharsets.UTF_8));
        if (matches || --triesLeft == 0) {
            secret = null;
        }
        return matches;
    }
}
