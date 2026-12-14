package com.tonic.seams;

import com.google.gson.Gson;
import com.google.gson.GsonBuilder;
import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import com.tonic.plugins.profiles.data.JagexAccount;
import com.tonic.plugins.profiles.data.JagexAccountCharacter;
import com.tonic.plugins.profiles.data.Profile;
import com.tonic.plugins.profiles.data.ProfileRef;
import com.tonic.plugins.profiles.session.ProfilesSession;

import javax.crypto.Cipher;
import javax.crypto.spec.IvParameterSpec;
import javax.crypto.spec.SecretKeySpec;
import java.io.PrintStream;
import java.io.ByteArrayOutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.security.MessageDigest;
import java.util.ArrayList;
import java.util.Base64;
import java.util.List;

/**
 * Records the encrypted profile store of {@link ProfilesSession} for the Rust port.
 *
 * <p>{@link #scenario} builds a store on a private {@code (Path, String)} constructor with reflection, runs the
 * scripted operations on it and reports what the store then holds, what it threw and the state of the two files.
 * {@link #encryptWithKey} writes a {@code profiles.db} body with an injected IV, so a synthetic v1 or v2 file is
 * byte-identical on every run.
 */
public final class ProfilesSeam
{
    private static final Gson GSON = new GsonBuilder().create();

    private ProfilesSeam()
    {
    }

    /**
     * Encrypts {@code plaintext} the way {@link ProfilesSession} saves it, with a fixed IV.
     *
     * @param base64Key the key, as the store holds it
     * @param plaintext the UTF-8 JSON to encrypt
     * @param ivHex     the 16-byte IV, hex
     * @return Base64(IV || AES/CBC/PKCS5Padding ciphertext), the exact file content
     */
    public static String encryptWithKey(String base64Key, String plaintext, String ivHex)
    {
        try
        {
            byte[] keyBytes = Base64.getDecoder().decode(base64Key);
            SecretKeySpec keySpec = new SecretKeySpec(keyBytes, "AES");
            byte[] iv = hex(ivHex);
            IvParameterSpec ivSpec = new IvParameterSpec(iv);

            Cipher cipher = Cipher.getInstance("AES/CBC/PKCS5Padding");
            cipher.init(Cipher.ENCRYPT_MODE, keySpec, ivSpec);
            byte[] cipherBytes = cipher.doFinal(plaintext.getBytes(StandardCharsets.UTF_8));

            byte[] combined = new byte[iv.length + cipherBytes.length];
            System.arraycopy(iv, 0, combined, 0, iv.length);
            System.arraycopy(cipherBytes, 0, combined, iv.length, cipherBytes.length);
            return Base64.getEncoder().encodeToString(combined);
        }
        catch (Exception e)
        {
            return "{\"error\":\"" + escape(String.valueOf(e)) + "\"}";
        }
    }

    /**
     * Runs a script of operations on a store over {@code workDir/profiles.db}.
     *
     * <p>Script: {@code {"file": "<exact initial profiles.db content; omitted = no file>",
     * "backup": "<initial profiles.db.bak content; omitted = none>", "freshLoad": bool,
     * "ops": [{"op": "<name>", ...}]}}. Ops: {@code load} (one more {@code loadProfilesFromFile}),
     * {@code check} ({@code name}), {@code updateLegacy} ({@code identifier, profile}), {@code removeLegacy}
     * ({@code identifier}), {@code addJagex} ({@code account}), {@code updateJagex} ({@code label, account}),
     * {@code removeJagex} ({@code label}), {@code getJagex} ({@code label}), {@code findRef} ({@code key}),
     * {@code findRefByName} ({@code name}), {@code profileNames}, {@code refs}, {@code getLegacy}, {@code getJagex}.
     *
     * <p>Result: {@code {legacy, jagex, loadError, migrated, exceptionClass, exceptionMessage,
     * backupExists, dbSha256, decryptedPlaintext, events}}; {@code migrated} is inferred (a backup appeared),
     * {@code decryptedPlaintext} is the file read back through a fresh store built with the same key.
     *
     * @param workDir   an existing empty directory
     * @param base64Key the key, or null to derive it from the device id
     * @param scriptJson the script
     * @return the result JSON
     */
    public static String scenario(String workDir, String base64Key, String scriptJson)
    {
        PrintStream prevErr = System.err;
        PrintStream prevOut = System.out;
        ByteArrayOutputStream err = new ByteArrayOutputStream();
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        System.setErr(new PrintStream(err));
        System.setOut(new PrintStream(out));
        try
        {
            return runScenario(Paths.get(workDir), base64Key, scriptJson);
        }
        finally
        {
            System.setErr(prevErr);
            System.setOut(prevOut);
        }
    }

    private static String runScenario(Path dir, String base64Key, String scriptJson)
    {
        JsonObject script = new JsonParser().parse(scriptJson).getAsJsonObject();
        try
        {
            Files.createDirectories(dir);
            Files.deleteIfExists(dir.resolve("profiles.db"));
            Files.deleteIfExists(dir.resolve("profiles.db.bak"));
            Files.deleteIfExists(dir.resolve("profiles.db.tmp"));
        }
        catch (Exception e)
        {
            return "{\"setup\":" + GSON.toJson(String.valueOf(e)) + "}";
        }
        Path file = dir.resolve("profiles.db");
        Path backup = dir.resolve("profiles.db.bak");

        JsonObject result = new JsonObject();
        List<String> events = new ArrayList<>();

        byte[] initialDb = null;
        byte[] initialBak = null;
        try
        {
            if (script.has("file") && !script.get("file").isJsonNull())
            {
                initialDb = script.get("file").getAsString().getBytes(StandardCharsets.UTF_8);
                Files.write(file, initialDb);
            }
            if (script.has("backup") && !script.get("backup").isJsonNull())
            {
                initialBak = script.get("backup").getAsString().getBytes(StandardCharsets.UTF_8);
                Files.write(backup, initialBak);
            }
            if (script.has("backupDir") && script.get("backupDir").getAsBoolean())
            {
                Files.createDirectory(backup);
            }
            if (script.has("tmpDir") && script.get("tmpDir").getAsBoolean())
            {
                Files.createDirectory(dir.resolve("profiles.db.tmp"));
            }
            if (script.has("readonlyFile") && script.get("readonlyFile").getAsBoolean())
            {
                file.toFile().setReadOnly();
            }
            if (script.has("fileHex") && !script.get("fileHex").isJsonNull())
            {
                Files.write(file, hex(script.get("fileHex").getAsString()));
            }
            if (script.has("fileIsDir") && script.get("fileIsDir").getAsBoolean())
            {
                Files.createDirectory(file);
            }
            if (script.has("backupDangling") && script.get("backupDangling").getAsBoolean())
            {
                Files.createSymbolicLink(backup, dir.resolve("no-such-dir").resolve("x"));
            }
        }
        catch (Exception e)
        {
            return errorResult(result, events, e, file, backup, base64Key);
        }

        ProfilesSession store;
        try
        {
            store = newStore(file, base64Key);
        }
        catch (Exception e)
        {
            return errorResult(result, events, e, file, backup, base64Key);
        }

        if (!script.has("freshLoad") || script.get("freshLoad").getAsBoolean())
        {
            try
            {
                store.loadProfilesFromFile();
                events.add("load");
            }
            catch (Exception e)
            {
                events.add("load:" + e.getClass().getName());
                return finish(result, events, e, store, file, backup, base64Key);
            }
        }

        JsonArray ops = script.getAsJsonArray("ops");
        Exception last = null;
        if (ops != null)
        {
            for (JsonElement element : ops)
            {
                JsonObject op = element.getAsJsonObject();
                String name = op.get("op").getAsString();
                last = null;
                try
                {
                    String detail = runOp(store, op);
                    events.add(name + (detail == null ? "" : ":" + detail));
                }
                catch (Exception e)
                {
                    last = e;
                    events.add(name + "!" + e.getClass().getName());
                    break;
                }
            }
        }
        return finish(result, events, last, store, file, backup, base64Key);
    }

    private static String runOp(ProfilesSession store, JsonObject op) throws Exception
    {
        String name = op.get("op").getAsString();
        switch (name)
        {
            case "load":
                store.loadProfilesFromFile();
                return null;
            case "check":
                store.checkNewName(str(op, "name"));
                return null;
            case "updateLegacy":
                store.updateLegacy(str(op, "identifier"), GSON.fromJson(op.get("profile"), Profile.class));
                return null;
            case "removeLegacy":
                return String.valueOf(store.removeLegacy(str(op, "identifier")));
            case "addJagex":
                store.addJagex(GSON.fromJson(op.get("account"), JagexAccount.class));
                return null;
            case "updateJagex":
                store.updateJagex(str(op, "label"), GSON.fromJson(op.get("account"), JagexAccount.class));
                return null;
            case "removeJagex":
                return String.valueOf(store.removeJagex(str(op, "label")));
            case "getJagex":
                JagexAccount account = store.getJagexAccount(str(op, "label"));
                return account == null ? "null" : GSON.toJson(account);
            case "findRef":
                ProfileRef found = store.findRef(str(op, "key"));
                return found == null ? "null" : found.getKey() + "=" + found.getName();
            case "findRefByName":
                ProfileRef byName = store.findRefByName(str(op, "name"));
                return byName == null ? "null" : byName.getKey() + "=" + byName.getName();
            case "profileNames":
                return GSON.toJson(store.getProfileNames());
            case "refs":
            {
                JsonArray refs = new JsonArray();
                for (ProfileRef each : store.getProfileRefs())
                {
                    JsonArray one = new JsonArray();
                    one.add(each.getKind().name());
                    one.add(each.getId());
                    one.add(each.getName());
                    one.add(each.getKey());
                    refs.add(one);
                }
                return GSON.toJson(refs);
            }
            case "getLegacy":
                return GSON.toJson(store.getLegacyProfiles());
            case "getJagexList":
                return GSON.toJson(store.getJagexAccounts());
            default:
                throw new IllegalArgumentException("unknown op " + name);
        }
    }

    private static String finish(JsonObject result, List<String> events, Exception last, ProfilesSession store,
                                 Path file, Path backup, String base64Key)
    {
        JsonArray eventArray = new JsonArray();
        for (String event : events)
        {
            eventArray.add(event);
        }
        result.add("events", eventArray);

        result.add("legacy", GSON.toJsonTree(store.getLegacyProfiles()));
        result.add("jagex", GSON.toJsonTree(store.getJagexAccounts()));
        result.add("loadError", store.getLoadError() == null ? com.google.gson.JsonNull.INSTANCE
                : new com.google.gson.JsonPrimitive(store.getLoadError()));
        result.addProperty("backupExists", Files.exists(backup));
        result.addProperty("migrated", migrated(store));
        result.addProperty("dbSha256", dbDigest(file, base64Key));

        if (last != null)
        {
            result.addProperty("exceptionClass", last.getClass().getName());
            result.addProperty("exceptionMessage", last.getMessage());
        }
        else
        {
            result.add("exceptionClass", com.google.gson.JsonNull.INSTANCE);
            result.add("exceptionMessage", com.google.gson.JsonNull.INSTANCE);
        }

        result.add("decryptedPlaintext", decryptThroughFreshStore(file, base64Key));
        return GSON.toJson(result);
    }

    private static String errorResult(JsonObject result, List<String> events, Exception e, Path file, Path backup,
                                      String base64Key)
    {
        JsonArray eventArray = new JsonArray();
        for (String event : events)
        {
            eventArray.add(event);
        }
        result.add("events", eventArray);
        result.add("legacy", new JsonArray());
        result.add("jagex", new JsonArray());
        result.add("loadError", com.google.gson.JsonNull.INSTANCE);
        result.addProperty("backupExists", Files.exists(backup));
        result.addProperty("dbSha256", dbDigest(file, base64Key));
        result.addProperty("exceptionClass", e.getClass().getName());
        result.addProperty("exceptionMessage", e.getMessage());
        result.add("decryptedPlaintext", com.google.gson.JsonNull.INSTANCE);
        return GSON.toJson(result);
    }

    private static boolean migrated(ProfilesSession store)
    {
        try
        {
            java.lang.reflect.Field field = ProfilesSession.class.getDeclaredField("migrated");
            field.setAccessible(true);
            return field.getBoolean(store);
        }
        catch (Exception e)
        {
            return false;
        }
    }

    private static byte[] hex(String text)
    {
        byte[] bytes = new byte[text.length() / 2];
        for (int i = 0; i < bytes.length; i++)
        {
            bytes[i] = (byte) Integer.parseInt(text.substring(2 * i, 2 * i + 2), 16);
        }
        return bytes;
    }

    /** Reads the saved file back through a fresh store: its decrypted JSON, or an error text. */
    private static JsonElement decryptThroughFreshStore(Path file, String base64Key)
    {
        if (!Files.exists(file))
        {
            return com.google.gson.JsonNull.INSTANCE;
        }
        try
        {
            ProfilesSession fresh = newStore(file, base64Key);
            fresh.loadProfilesFromFile();
            if (fresh.getLoadError() != null)
            {
                return new com.google.gson.JsonPrimitive("loadError: " + fresh.getLoadError());
            }
            JsonObject root = new JsonObject();
            root.addProperty("version", 2);
            root.add("legacy", GSON.toJsonTree(fresh.getLegacyProfiles()));
            root.add("jagex", GSON.toJsonTree(fresh.getJagexAccounts()));
            return root;
        }
        catch (Exception e)
        {
            return new com.google.gson.JsonPrimitive("exception: " + e);
        }
    }

    private static ProfilesSession newStore(Path file, String base64Key) throws Exception
    {
        String key = base64Key;
        if (key == null)
        {
            java.lang.reflect.Method generate = ProfilesSession.class.getDeclaredMethod("generateAESKey");
            generate.setAccessible(true);
            key = (String) generate.invoke(null);
        }
        java.lang.reflect.Constructor<ProfilesSession> ctor =
                ProfilesSession.class.getDeclaredConstructor(Path.class, String.class);
        ctor.setAccessible(true);
        return ctor.newInstance(file, key);
    }

    private static String str(JsonObject op, String field)
    {
        JsonElement value = op.get(field);
        return value == null || value.isJsonNull() ? null : value.getAsString();
    }

    /**
     * The SHA-256 of what the file holds, independent of the random IV a save picks: the decrypted
     * plaintext when the key reads it, else the raw bytes, else null when there is no file.
     */
    private static String dbDigest(Path file, String base64Key) {
        try {
            if (!Files.exists(file)) {
                return null;
            }
            byte[] raw = Files.readAllBytes(file);
            byte[] plain = raw;
            if (base64Key != null) {
                try {
                    byte[] combined = Base64.getDecoder().decode(new String(raw, StandardCharsets.UTF_8).trim());
                    Cipher cipher = Cipher.getInstance("AES/CBC/PKCS5Padding");
                    cipher.init(Cipher.DECRYPT_MODE, new SecretKeySpec(Base64.getDecoder().decode(base64Key), "AES"),
                            new IvParameterSpec(combined, 0, 16));
                    plain = cipher.doFinal(combined, 16, combined.length - 16);
                } catch (Exception ignored) {
                    plain = raw;
                }
            }
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            byte[] hash = digest.digest(plain);
            StringBuilder text = new StringBuilder();
            for (byte b : hash) {
                text.append(String.format("%02x", b));
            }
            return text.toString();
        } catch (Exception e) {
            return "error: " + e;
        }
    }

    private static String sha256(Path file)
    {
        try
        {
            if (!Files.exists(file))
            {
                return null;
            }
            MessageDigest digest = MessageDigest.getInstance("SHA-256");
            byte[] hash = digest.digest(Files.readAllBytes(file));
            StringBuilder text = new StringBuilder();
            for (byte b : hash)
            {
                text.append(String.format("%02x", b));
            }
            return text.toString();
        }
        catch (Exception e)
        {
            return "error: " + e;
        }
    }

    private static String escape(String text)
    {
        return text.replace("\\", "\\\\").replace("\"", "\\\"");
    }
}
