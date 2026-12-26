package dev.abin.phonebridge;

import java.io.Closeable;
import java.io.IOException;
import java.util.ArrayList;
import java.util.EnumSet;
import java.util.List;
import java.util.Set;

/** One call's mutes on the phone. */
final class PhoneMutes implements Closeable {
    interface Phone {
        void apply(DeviceMute.Part part, boolean muted) throws Exception;

        /** Has the mutes lifted if this process dies; closing it calls that off. */
        Closeable guard() throws IOException;

        void refused(DeviceMute.Part part, Exception error);
    }

    private final Phone phone;
    private final List<DeviceMute> mutes = new ArrayList<>();
    private final Set<DeviceMute.Part> reported = EnumSet.noneOf(DeviceMute.Part.class);
    private Closeable guard;
    private volatile boolean macHasSound;
    private volatile long lastSentToMac;

    PhoneMutes(Phone phone, Set<DeviceMute.Part> parts) {
        this.phone = phone;
        for (DeviceMute.Part part : parts) {
            mutes.add(new DeviceMute(part));
        }
    }

    /** The Mac's audio went into the call at {@code now}. */
    void heardMac(long now) {
        for (DeviceMute mute : mutes) {
            if (mute.part != DeviceMute.Part.SOUND) {
                mute.heardMac(now);
            } else if (macHasSound) {
                // As old as the last sound sent: a call that isn't captured any more would be
                // heard nowhere.
                mute.heardMac(Math.min(now, lastSentToMac));
            }
        }
    }

    /** What was captured of the caller went to the Mac at {@code now}. */
    void sentToMac(long now, byte[] pcm, int length) {
        lastSentToMac = now;
        // Some phones may let the call be captured and deliver nothing but zeros.
        for (int i = 0; i < length && !macHasSound; i++) {
            macHasSound = pcm[i] != 0;
        }
    }

    void follow(long now) {
        for (DeviceMute mute : mutes) {
            DeviceMute.Step step = mute.next(now);
            if (step != DeviceMute.Step.NONE) {
                apply(mute, step == DeviceMute.Step.MUTE);
            }
        }
    }

    private void apply(DeviceMute mute, boolean muted) {
        try {
            if (muted && guard == null) {
                guard = phone.guard();
            }
            phone.apply(mute.part, muted);
            mute.applied(muted);
        } catch (Exception error) {
            if (reported.add(mute.part)) {
                phone.refused(mute.part, error);
            }
        }
    }

    @Override
    public void close() throws IOException {
        boolean lifted = true;
        for (DeviceMute mute : mutes) {
            if (mute.isMuted()) {
                apply(mute, false);
            }
            lifted &= !mute.isMuted();
        }
        if (guard != null && lifted) {
            guard.close();
        }
    }
}
