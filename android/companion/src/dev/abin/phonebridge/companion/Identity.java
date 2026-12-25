package dev.abin.phonebridge.companion;

import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;

import java.io.IOException;
import java.security.GeneralSecurityException;
import java.security.KeyPairGenerator;
import java.security.KeyStore;
import java.security.spec.ECGenParameterSpec;

import javax.net.ssl.KeyManager;
import javax.net.ssl.KeyManagerFactory;
import javax.security.auth.x500.X500Principal;

/** This phone's key and certificate; the key never leaves Android's keystore. */
final class Identity {
    private static final String STORE = "AndroidKeyStore";
    private static final String ALIAS = "link";

    final KeyManager[] keys;
    final String fingerprint;

    private Identity(KeyManager[] keys, String fingerprint) {
        this.keys = keys;
        this.fingerprint = fingerprint;
    }

    /** Slow the first time, when it makes the key. */
    static synchronized Identity load() throws GeneralSecurityException, IOException {
        KeyStore store = KeyStore.getInstance(STORE);
        store.load(null);
        if (!store.containsAlias(ALIAS)) {
            KeyPairGenerator generator = KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, STORE);
            generator.initialize(new KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_SIGN)
                    .setAlgorithmParameterSpec(new ECGenParameterSpec("secp256r1"))
                    // TLS hands the keystore a digest it has already computed.
                    .setDigests(KeyProperties.DIGEST_NONE, KeyProperties.DIGEST_SHA256)
                    .setCertificateSubject(new X500Principal("CN=PhoneBridge"))
                    .build());
            generator.generateKeyPair();
        }
        KeyManagerFactory factory = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm());
        factory.init(store, null);
        return new Identity(factory.getKeyManagers(), Fingerprint.of(store.getCertificate(ALIAS)));
    }
}
