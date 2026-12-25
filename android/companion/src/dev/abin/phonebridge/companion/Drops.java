package dev.abin.phonebridge.companion;

/**
 * Tells Android dropping Wireless debugging, as it does when the phone moves
 * to another access point, from Android refusing to turn it on.
 */
final class Drops {
    /** A refusal, such as asking whether to allow a new network, comes at once. */
    private static final long REFUSAL_MS = 2_000;

    private long turnedOnAt = Long.MIN_VALUE / 2;

    void turnedOn(long now) {
        turnedOnAt = now;
    }

    /** Whether to turn it on again now that it went off. Never after a refusal: that would repeat the prompt. */
    boolean shouldUndo(long now) {
        return now - turnedOnAt > REFUSAL_MS;
    }
}
