package dev.abin.phonebridge;

/**
 * Keeps the phone's own microphone or sound out of a call while the Mac's
 * audio is going into it, so the caller hears only the Mac and the call plays
 * only there.
 *
 * Android's microphone mute can't do this: Telecom follows it and mutes the
 * call itself at the modem, the Mac's audio included. Nor can muting the call
 * volume: at zero, the earpiece still plays. Qualcomm's audio HAL takes a
 * "device mute" for either direction of the call instead, which leaves alone
 * what is captured and played for the Mac. Phones without it ignore the
 * request.
 *
 * The HAL carries a mute over into the next call, so each one has to be
 * lifted; {@link MuteGuard} does it for a helper that was killed.
 */
final class DeviceMute {
    enum Part {
        MIC("tx", "mute: "),
        SOUND("rx", "sound: ");

        final String direction;
        /** Starts the error the Mac gets when the phone refuses. */
        final String problem;

        Part(String direction, String problem) {
            this.direction = direction;
            this.problem = problem;
        }
    }

    /** How long the Mac's audio may pause; longer means it sleeps or is out of reach. */
    static final long MAC_QUIET_MS = 1_500;
    /** A call can switch devices (speaker, a headset), so the mute is set again this often. */
    static final long REFRESH_MS = 2_000;

    enum Step { NONE, MUTE, UNMUTE }

    final Part part;
    private boolean muted;
    private boolean heardMac;
    private long lastMacAudio;
    private long nextMute;
    private long nextUnmute;

    DeviceMute(Part part) {
        this.part = part;
    }

    /** The Mac's audio went into the call at {@code now}. */
    synchronized void heardMac(long now) {
        heardMac = true;
        lastMacAudio = now;
    }

    synchronized Step next(long now) {
        boolean macLive = heardMac && now - lastMacAudio < MAC_QUIET_MS;
        if (macLive && now >= nextMute) {
            nextMute = now + REFRESH_MS;
            nextUnmute = now;
            return Step.MUTE;
        }
        if (!macLive && muted && now >= nextUnmute) {
            nextUnmute = now + REFRESH_MS;
            nextMute = now;
            return Step.UNMUTE;
        }
        return Step.NONE;
    }

    /** The phone took it; a refused unmute is tried again. */
    synchronized void applied(boolean muted) {
        this.muted = muted;
    }

    synchronized boolean isMuted() {
        return muted;
    }

    /** Qualcomm's audio HAL parameters for muting or unmuting one direction of the call. */
    static String parameters(Part part, boolean muted) {
        return "device_mute=" + muted + ";direction=" + part.direction;
    }

    static void apply(Part part, boolean muted) throws Exception {
        Object status = Class.forName("android.media.AudioSystem")
                .getMethod("setParameters", String.class)
                .invoke(null, parameters(part, muted));
        if (!Integer.valueOf(0).equals(status)) {
            throw new IllegalStateException("the phone refused (" + status + ")");
        }
    }

    static void liftAll() {
        for (Part part : Part.values()) {
            try {
                apply(part, false);
            } catch (Exception unsupported) {
                System.out.println("NOTE nothing to unmute: " + unsupported);
            }
        }
    }
}
