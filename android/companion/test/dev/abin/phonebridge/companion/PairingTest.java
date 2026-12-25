package dev.abin.phonebridge.companion;

import java.nio.charset.StandardCharsets;

/** Runs with scripts/build-android-companion.sh, on the Mac's own JDK. */
public final class PairingTest {
    private static final String OWN = "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567ABCDEFGHIJKLMNOPQRST";
    private static int passed;

    private PairingTest() {
    }

    public static void main(String[] args) {
        // RFC 4648 test vectors, without padding.
        check(Fingerprint.base32("foobar".getBytes(StandardCharsets.UTF_8)).equals("MZXW6YTBOI"), "base32");
        check(Fingerprint.base32("fooba".getBytes(StandardCharsets.UTF_8)).equals("MZXW6YTB"), "base32 without a rest");

        Pairing pairing = new Pairing();
        check(pairing.code(OWN, 0) == null && !pairing.accept("", 0), "nothing pairs until a code is open");

        pairing.open(0);
        String code = pairing.code(OWN, 0);
        check(code.matches("ABCD-EFGH-IJKL-MNOP-QRST-[A-Z2-7]{4}-[A-Z2-7]{4}"), "the fingerprint, then the secret");
        check(!pairing.accept("AAAA", 1), "refuses a wrong secret");
        check(pairing.accept(secret(code), 1), "accepts the right one");
        check(!pairing.accept(secret(code), 2), "only once");

        pairing.open(0);
        code = pairing.code(OWN, 0);
        check(!pairing.accept(secret(code), Pairing.OPEN_MS), "not after it expires");

        pairing.open(0);
        code = pairing.code(OWN, 0);
        for (int i = 0; i < 5; i++) {
            pairing.accept("WRONG", 1);
        }
        check(!pairing.accept(secret(code), 1), "not after five wrong tries");
        System.out.println("PairingTest: " + passed + " passed");
    }

    private static String secret(String code) {
        return code.replace("-", "").substring(Pairing.FINGERPRINT_CHARS);
    }

    private static void check(boolean holds, String what) {
        if (!holds) {
            throw new AssertionError(what);
        }
        passed++;
    }
}
