package dev.abin.phonebridge.companion;

/**
 * Tells Android dropping Wireless debugging, as it does when the phone moves
 * to another access point, from Android refusing to turn it on.
 */
final class Drops {
    /** A refusal, such as asking whether to allow a new network, takes a few milliseconds. */
    private static final long REFUSAL_MS = 500;

    /** Keeps a refusal that a busy phone reports late from repeating the prompt over and over. */
    private static final long UNDO_AGAIN_MS = 60_000;

    private boolean on;
    private long onSince;
    private long undoneAt = -UNDO_AGAIN_MS;

    /**
     * Whether the setting, now {@code isOn}, was dropped and should be turned
     * on again. Never after a refusal: that would repeat Android's prompt.
     */
    boolean changed(boolean isOn, long now) {
        boolean dropped = on && !isOn && now - onSince > REFUSAL_MS && now - undoneAt >= UNDO_AGAIN_MS;
        if (dropped) {
            undoneAt = now;
        }
        if (isOn && !on) {
            onSince = now;
        }
        on = isOn;
        return dropped;
    }
}
