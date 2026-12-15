package com.tonic.services.hub;

import com.tonic.Logger;
import com.tonic.nativebridge.NativeBridge;
import com.tonic.nativebridge.NativeHub;
import com.google.gson.Gson;
import com.google.gson.GsonBuilder;
import com.tonic.Static;

import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/**
 * What the Hub remembers between runs, in ~/.runelite/vitalite/hub/state.json: the repositories, the installed plugins,
 * the newest signed sequence seen per repository, jars to delete at next start and whether the third-party warning was
 * shown.
 */
public final class HubState {
    public static final Path DIR = Static.VITA_DIR.resolve("hub");
    public static final Path PLUGINS = DIR.resolve("plugins");
    private static final Path FILE = DIR.resolve("state.json");
    private static final Gson GSON = new GsonBuilder().setPrettyPrinting().disableHtmlEscaping().create();
    private static HubState instance;

    /** A plugin the Hub installed. */
    public static final class Installed {
        public String id;
        public String repo;
        public String version;
        public String sha256;
        public String file;
        public List<String> requires = new ArrayList<>();

        /** @return the plugins it requires, never null */
        public List<String> required() {
            return requires == null ? List.of() : requires;
        }
    }

    public List<HubRepo> repos = new ArrayList<>();
    public Map<String, Installed> installed = new LinkedHashMap<>();
    public Map<String, Long> sequences = new LinkedHashMap<>();
    public List<String> pendingDeletes = new ArrayList<>();
    public boolean thirdPartyWarned;
    private transient Path directory;

    /** @return the state, read from disk the first time */
    public static synchronized HubState get() {
        if (instance == null) {
            instance = read();
        }
        return instance;
    }

    private static HubState read() {
        return readIn(DIR);
    }

    /**
     * @param dir the hub directory to read {@code state.json} from
     * @return the state found there, normalized
     */
    public static HubState readIn(Path dir) {
        if (dir == null) {
            throw new NullPointerException();
        }
        if (NativeBridge.use("hub")) {
            Object[] result = NativeHub.readState(dir.toString());
            for (char[] line : (char[][]) result[1]) {
                Logger.error(new String(line));
            }
            HubState state = fromSnapshot((Object[]) result[0]);
            state.directory = dir;
            return state;
        }
        Path file = dir.resolve("state.json");
        HubState state = null;
        try {
            if (Files.isRegularFile(file)) {
                state = GSON.fromJson(Files.readString(file, StandardCharsets.UTF_8), HubState.class);
            }
        } catch (IOException | RuntimeException e) {
            Logger.error("Vita Hub: could not read " + file + ": " + e.getMessage());
        }
        if (state == null) {
            state = new HubState();
        }
        state.directory = dir;
        state.normalize();
        return state;
    }

    private void normalize() {
        if (repos == null) {
            repos = new ArrayList<>();
        }
        if (installed == null) {
            installed = new LinkedHashMap<>();
        }
        if (sequences == null) {
            sequences = new LinkedHashMap<>();
        }
        if (pendingDeletes == null) {
            pendingDeletes = new ArrayList<>();
        }
        repos.removeIf(repo -> repo == null || repo.url == null || repo.official && !HubRepo.OFFICIAL_URL.equals(repo.url));
        HubRepo official = null;
        for (HubRepo repo : repos) {
            if (HubRepo.OFFICIAL_URL.equals(repo.url)) {
                official = repo;
            }
        }
        if (official == null) {
            official = new HubRepo(HubRepo.OFFICIAL_URL, true);
        } else {
            repos.remove(official);
        }
        official.official = true;
        repos.add(0, official);
    }

    /** Writes the state to disk. */
    public synchronized void save() {
        saveTo(directory != null ? directory : DIR);
    }

    /**
     * @param dir the hub directory to write {@code state.json} into
     */
    public synchronized void saveTo(Path dir) {
        if (NativeBridge.use("hub")) {
            for (char[] line : NativeHub.saveState(dir.toString(), snapshot(this))) {
                Logger.error(new String(line));
            }
            return;
        }
        Path file = dir.resolve("state.json");
        try {
            Files.createDirectories(dir);
            Path temporary = dir.resolve("state.json.tmp");
            Files.writeString(temporary, GSON.toJson(this), StandardCharsets.UTF_8);
            Files.move(temporary, file, StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE);
        } catch (IOException e) {
            Logger.error("Vita Hub: could not save " + file + ": " + e.getMessage());
        }
    }

    /** @return the directory this state was read from, or the hub directory */
    Path directory() {
        return directory != null ? directory : DIR;
    }

    static char[] chars(String text) {
        return text == null ? null : text.toCharArray();
    }

    static String string(char[] chars) {
        return chars == null ? null : new String(chars);
    }

    /** The flattened snapshot {@code NativeHub} reads, in its documented layout. */
    static Object[] snapshot(HubState state) {
        Object[] out = new Object[18];
        if (state.repos != null) {
            char[][] urls = new char[state.repos.size()][];
            boolean[] official = new boolean[state.repos.size()];
            boolean[] enabled = new boolean[state.repos.size()];
            for (int index = 0; index < state.repos.size(); index++) {
                HubRepo repo = state.repos.get(index);
                if (repo != null) {
                    urls[index] = chars(repo.url);
                    official[index] = repo.official;
                    enabled[index] = repo.enabled;
                }
            }
            out[0] = urls;
            out[1] = official;
            out[2] = enabled;
        }
        if (state.installed != null) {
            int count = state.installed.size();
            char[][] keys = new char[count][];
            boolean[] valueNull = new boolean[count];
            char[][] ids = new char[count][];
            char[][] repos = new char[count][];
            char[][] versions = new char[count][];
            char[][] sha256s = new char[count][];
            char[][] files = new char[count][];
            List<char[]> flat = new ArrayList<>();
            int[] offsets = new int[count];
            int[] lengths = new int[count];
            int index = 0;
            for (Map.Entry<String, Installed> entry : state.installed.entrySet()) {
                keys[index] = chars(entry.getKey());
                Installed installed = entry.getValue();
                valueNull[index] = installed == null;
                if (installed != null) {
                    ids[index] = chars(installed.id);
                    repos[index] = chars(installed.repo);
                    versions[index] = chars(installed.version);
                    sha256s[index] = chars(installed.sha256);
                    files[index] = chars(installed.file);
                }
                offsets[index] = flat.size();
                if (installed == null || installed.requires == null) {
                    lengths[index] = -1;
                } else {
                    lengths[index] = installed.requires.size();
                    for (String required : installed.requires) {
                        flat.add(chars(required));
                    }
                }
                index++;
            }
            out[3] = keys;
            out[4] = valueNull;
            out[5] = ids;
            out[6] = repos;
            out[7] = versions;
            out[8] = sha256s;
            out[9] = files;
            out[10] = flat.toArray(new char[0][]);
            out[11] = offsets;
            out[12] = lengths;
        }
        if (state.sequences != null) {
            char[][] keys = new char[state.sequences.size()][];
            long[] values = new long[state.sequences.size()];
            boolean[] valueNull = new boolean[state.sequences.size()];
            int index = 0;
            for (Map.Entry<String, Long> entry : state.sequences.entrySet()) {
                keys[index] = chars(entry.getKey());
                valueNull[index] = entry.getValue() == null;
                values[index] = entry.getValue() == null ? 0 : entry.getValue();
                index++;
            }
            out[13] = keys;
            out[14] = values;
            out[15] = valueNull;
        }
        if (state.pendingDeletes != null) {
            char[][] pending = new char[state.pendingDeletes.size()][];
            for (int index = 0; index < state.pendingDeletes.size(); index++) {
                pending[index] = chars(state.pendingDeletes.get(index));
            }
            out[16] = pending;
        }
        out[17] = new boolean[]{state.thirdPartyWarned};
        return out;
    }

    /** A state holding exactly what a snapshot carries; its directory is the caller's to set. */
    static HubState fromSnapshot(Object[] snap) {
        HubState state = new HubState();
        char[][] urls = (char[][]) snap[0];
        boolean[] official = (boolean[]) snap[1];
        boolean[] enabled = (boolean[]) snap[2];
        if (urls != null) {
            for (int index = 0; index < urls.length; index++) {
                HubRepo repo = new HubRepo(string(urls[index]), official != null && official[index]);
                repo.enabled = enabled != null && enabled[index];
                state.repos.add(repo);
            }
        }
        char[][] keys = (char[][]) snap[3];
        boolean[] valueNull = (boolean[]) snap[4];
        if (keys != null) {
            char[][] ids = (char[][]) snap[5];
            char[][] repos = (char[][]) snap[6];
            char[][] versions = (char[][]) snap[7];
            char[][] sha256s = (char[][]) snap[8];
            char[][] files = (char[][]) snap[9];
            char[][] flat = (char[][]) snap[10];
            int[] offsets = (int[]) snap[11];
            int[] lengths = (int[]) snap[12];
            for (int index = 0; index < keys.length; index++) {
                Installed installed = null;
                if (valueNull == null || !valueNull[index]) {
                    installed = new Installed();
                    installed.id = string(ids[index]);
                    installed.repo = string(repos[index]);
                    installed.version = string(versions[index]);
                    installed.sha256 = string(sha256s[index]);
                    installed.file = string(files[index]);
                    if (lengths[index] < 0) {
                        installed.requires = null;
                    } else {
                        List<String> requires = new ArrayList<>();
                        for (int at = offsets[index]; at < offsets[index] + lengths[index]; at++) {
                            requires.add(string(flat[at]));
                        }
                        installed.requires = requires;
                    }
                }
                state.installed.put(string(keys[index]), installed);
            }
        }
        char[][] seqKeys = (char[][]) snap[13];
        long[] seqValues = (long[]) snap[14];
        boolean[] seqNull = (boolean[]) snap[15];
        if (seqKeys != null) {
            for (int index = 0; index < seqKeys.length; index++) {
                state.sequences.put(string(seqKeys[index]), seqNull != null && seqNull[index] ? null : seqValues[index]);
            }
        }
        char[][] pending = (char[][]) snap[16];
        if (pending != null) {
            for (char[] entry : pending) {
                state.pendingDeletes.add(string(entry));
            }
        }
        boolean[] warned = (boolean[]) snap[17];
        state.thirdPartyWarned = warned != null && warned.length > 0 && warned[0];
        return state;
    }

    /**
     * @param url a repository's plugins.json address
     * @return the repository with that address, or null
     */
    public synchronized HubRepo repo(String url) {
        for (HubRepo repo : repos) {
            if (repo.url.equals(url)) {
                return repo;
            }
        }
        return null;
    }

    /** @return the official repository */
    public synchronized HubRepo official() {
        return repos.get(0);
    }
}
