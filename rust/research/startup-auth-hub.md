# Scope A — Startup

## Unit: `startup-host` — PRE-JVM

**Sources:** `src/main/java/com/tonic/VitaLite.java:14-98`, `src/main/java/com/tonic/vitalite/Main.java:40-148`, `src/main/java/com/tonic/util/JVMLauncher.java:10-38`.

### Exact ordered Rust-host sequence

1. **Resolve dirs before any output**
   - `user.home` → `RUNELITE_DIR=~/.runelite`, `VITA_DIR=~/.runelite/vitalite` (`base-api/.../Static.java:23-24`).
   - `REPOSITORY_DIR=VITA_DIR/repository2` (`Main.java:34`).
   - Leading `-Dkey[=value]` exe tokens (mirroring a `java` launcher) are consumed as JVM init `-D`s, not program args; `-Duser.home` alters resolution above. No other leading-token stripping.

2. **Mode scan (no output, no log yet)**
   - `directSafeLaunch = args.iter().any(|a| a == "-safeLaunch")` — exact token only, mirroring `VitaLite.java:87-94`. `--safeLaunch` does **not** set this; it is only recognized later by `OptionsParser` (`OptionsParser.java:56-60` strips one or two leading dashes).

3a. **Direct `-safeLaunch`: install log tee first** (new-unit `log-tee` below), then create JVM with **no JVMLauncher child flags**, then call `HostedMain.begin(args)` → Rust bootstrap/artifact phase → `HostedMain.launch(...)`. No version gate (mirrors `VitaLite.java:16-20` → `Main.main`).

3b. **Not direct: version gate, still unlogged** (mirrors parent JVM in `VitaLite.java:21-30`):
   1. `current = Versioning.getVitaLiteVersion()` (`Versioning.java:20-36`): `Implementation-Version` from `META-INF/MANIFEST.MF` of the shell jar Rust ships; if manifest attr null → print `Could not find manifest, assuming dev environment` to stdout, fall back to `getLiveRuneliteVersion()`; `IOException` → `"UNKNOWN"`.
   2. `shaded = (shellJarPath.contains("shaded") || endsWith(".jar")) && !isLaunchedFromIde()` where IDE = classpath contains `IntelliJ IDEA` or `idea_rt.jar` or `eclipse` (`Versioning.java:42-51`). Rust uses its constructed classpath string for this test.
   3. If not shaded → skip gate; JVM mode = **child flags**; hosted args synthesized as `["-safeLaunch"] + args` (mirrors `VitaLite.java:26-29`).
   4. If shaded → `isOutOfDate(current,args)` (`VitaLite.java:37-71`):
      - `live = getLiveRuneliteVersion()`; if `"unknown"` throw `IOException("the live RuneLite version could not be read")`.
      - `latest = getLatestVitaLiteReleaseTag()`.
      - Either failure → caught inside: `Warning: Could not check for updates ({e}). Starting VitaLite version {current} anyway.` on stderr, return false → proceed with child flags.
      - Branch 1 `{current}.startsWith(live)==false`: stdout `VitaLite version {current} is out of date. Latest version is {live}.`; Rust options-parse (side effects §Unit `options-parser`); `SelfUpdate.checkAndUpdate()` (Rust `versioning` unit + Java dialog, below); stderr `Warning: You are running VitaLite version {current} but the latest version is {live}. Please update to the latest version.`; **exit 0**.
      - Branch 2 `current != latest`: same prints with `{latest}`; options-parse; `SelfUpdate.showUpdateAvailableDialog(current,latest,true)`; same stderr warning; **exit 0**.
      - Else stdout `VitaLite version {current} is up to date.`, proceed child-flags mode.
   5. Dialog display is Java/Swing: for branches 1–2 Rust creates a short-lived JVM (base options only, §JVM options) and calls `HostedMain.showUpdateAvailableDialog/showWaitForUpdateDialog/showOutOfDateDialog`, then exits 0. HTTP decisions behind the dialogs are Rust (`versioning`).

4. **JVM creation** (`jni 0.22.4`, `JavaVM::with_libjvm`), thread attached/named `main`:
   - Always: `-Djava.class.path=<cp>` where `<cp>` = shell-jar absolute path prepended to existing classpath iff not already a substring (`VitaLite.java:73-85` logic), `pathSeparator`-joined.
   - **Child-flags mode only** (every path except direct `-safeLaunch` and dialog JVM), in this order (`JVMLauncher.java:15-23`):
     ```
     -XX:+DisableAttachMechanism
     -Drunelite.launcher.blacklistedDlls=RTSSHooks.dll,RTSSHooks64.dll,NahimicOSD.dll,NahimicMSIOSD.dll,Nahimic2OSD.dll,Nahimic2DevProps.dll,k_fps32.dll,k_fps64.dll,SS2DevProps.dll,SS2OSD.dll,GTIII-OSD64-GL.dll,GTIII-OSD64-VK.dll,GTIII-OSD64.dll
     -XX:CompileThreshold=1500
     -XX:+UseSerialGC
     -XX:+UseStringDeduplication
     ```
     (commented `-Xmx300m`/`-Xss2m` absent).

5. **`HostedMain.begin(args)`** (Java, replaces head of `Main.main:42-72`, executed logged, on calling thread):
   ```java
   public static String[] begin(String[] args);
   ```
   Body, in order: **no** `LogFileManager.initialize()` call when Rust system prop `vitalite.log.tee=rust` is present (Rust fd-tee is the implementation; `LogFileManager` class kept binary-compatible, `initialize()` early-returns under that prop) → otherwise call it (dev/JVM-only launches). Then `Static.getCliArgs().parse(args)` → `_checkAudio()` → if `!isSafeLaunch()`: stderr `Safe launch not satisfied, VitaLite will not start.` + `System.exit(0)` (`Main.java:46-50`) → `ProxyManager.process(getProxy())` if non-null → `AutoLogin.setCredentials(getLegacyLogin())` if non-null, then same for `getJagexLogin()` (second overwrites first) → if `getTargetBootstrap()!=null` `System.setProperty("forced.runelite.version", v)` (unconditional, even `""`) → if `getWorld()>0` `WorldSetter.setWorld(...)` → `JvmParams.set()` → return passthru args.
   - `JvmParams.set()` stays Java (`JvmParams.java:9-31`): `HardwareAccelerationMode.defaultMode(os)` (`HardwareAccelerationMode.java:73-84`): Windows→`DIRECTDRAW {sun.java2d.d3d=true, sun.java2d.opengl=false}`, macOS→`OPENGL {sun.java2d.metal=false, sun.java2d.opengl=true}`, Linux/Other→`OFF {sun.java2d.opengl=false}`; macOS adds `apple.awt.application.appearance=system`; plus `runelite.launcher.version=LauncherVersionUtil.getLauncherVersion()`; each set only if absent. `OS.parseOs` (`runelite/jvm/OS.java:19-35`) checks `mac|darwin` before `win` before `linux` (darwin contains `win` — order is load-bearing).

6. **Rust middle phase** (logged through Rust log facade, §`log-tee`):
   `Files.createDirectories(REPOSITORY_DIR)` equivalent → `bootstrap-updater` → `artifact-loader` (+`signer-mapper`) → unless `runInjector`: `patch-applier`.

7. **`HostedMain.launch(...)`** (Java, replaces `Main.java:77-107` tail):
   ```java
   public static void launch(String[] passthruArgs, String[] jarUrls,
       String[] rlNames, byte[][] rlBytes, String[] gpNames, byte[][] gpBytes,
       String[] certClasses, String[] certJarUrls, int[] certCounts, byte[][] certDers,
       String[] signerBlacklist, boolean runInjector, String port);
   ```
   Body, in order: build `Libs` from transferred maps (§`artifact-loader`) → `SignerMapper.installBlacklist(signerBlacklist)` → `loadClassLoader()` (`Main.java:139-147`: two `RLClassLoader(URLS)`, `UIManager.put("ClassLoader",CLASSLOADER)` iff `!isRunningFromShadedJar()`, set thread context loader, `Static.set(CLASSLOADER,"CLASSLOADER")`) → if `runInjector`: Java dev pipeline `PatchGenerator.enableCapture(); Injector.patch(); RLInjector.patch(); InjectionFailures.throwIfAny();` then try `PatchGenerator.writePatchesZip("src/main/resources")` + stdout `[Main] Patch generation complete: {stats}`, catch → stderr `[Main] Failed to write patches.zip: {msg}` and continue (`Main.java:79-97`) → `MappingProvider.getMappings().clear()` → if `port!=null` `LauncherCom.sendReadySignal(Integer.parseInt(port),"Done")` (`LauncherCom.java:8-17`: TCP localhost, `println`, IOException → stderr `Could not send ready signal: {msg}`, swallowed) → `CLASSLOADER.launch(passthruArgs)` (appends `--disable-telemetry`, prints `RuneLite started with arguments: …`, reflective `net.runelite.client.RuneLite.main`; `RLClassLoader.java:64-78`) → `Install.install()` (`Install.java:31-35`) → `Logger.norm("VitaLite started. - Did you know... " + CatFacts.get(-1))`.

8. **Dialog entry points** (Java kept, called only by step 3b):
   ```java
   public static void showUpdateAvailableDialog(String current, String target, boolean vita);
   public static void showWaitForUpdateDialog(String rlVersion);
   public static void showOutOfDateDialog();
   ```
   delegating to existing `SelfUpdate` statics (`SelfUpdate.java:99-185`). Kept Java: Swing `JOptionPane`/`Desktop.browse` are JVM-bound; HTTP decisions feeding them are Rust.

### Rust port signatures (`port.rs`)
```rust
pub enum StartupDecision { DirectSafeLaunch, ChildFlags { hosted_args: Vec<String> }, Exit(i32) }
pub fn scan_safe_launch(args: &[String]) -> bool;
pub fn child_jvm_flags() -> Vec<String>;
pub fn build_classpath(shell_jar_abs: &Path, existing: &str) -> String;
pub fn is_shaded_jar(jar_path: &str, classpath: &str) -> bool;
```
Threading: single host thread (`main`) drives 5→7; `begin`/`launch` block it. Errors from Java across JNI in step 5/7: Rust clears pending exception and applies §Exit paths.

### Seam
`com.tonic.seams.StartupSeam` (module `src`): `String decide(String[] args, String shellJarPath, String classpath)` → JSON `{decision, hostedArgs, currentVersion, liveVersion, latestTag, shaded, exitCode}` capturing stdout/stderr lines and `System.exit` (seam JVM uses a security-exit trap: subclass exit via reflective `Runtime.exit` interception is not available — instead seam records by running each case in a fresh JVM process from the generator with `-Duser.home=<tmp>` and capturing process stdout/stderr/exit code; generator supplies fake HTTP via local server pointed to by seam-only system props `seam.bootstrapUrl`, `seam.latestReleaseUrl` read by seam-branch code paths only). Edge cases: `-safeLaunch` mid-list; `--safeLaunch`; shaded+up-to-date; shaded+branch1 with/without release; shaded+branch2; version fetch failure→warning+proceed; non-shaded; `-help` in outdated branch.

### Faithfulness traps
- Parent-process `System.exit(0)` after child spawn (`VitaLite.java:30`) disappears in-process: external launcher now waits for client lifetime. Inherent, accepted.
- `Main.main` in direct mode had **no** version gate; keep.
- `CatFacts.get(-1)`, `AudioDeviceChecker`, `LauncherCom`, `AutoLogin`, `WorldSetter`, `Install`, `JvmParams` stay Java (one-time startup calls; `AudioDeviceChecker` needs `javax.sound` `AudioSystem.getMixerInfo()`, `AudioDeviceChecker.java:17-25`; `AutoLogin.setCredentials` uses `java.util.Properties` load, `AutoLogin.java:31-66`).

---

## Unit: `versioning` — PURE (pre-JVM HTTP)

**Sources:** `src/main/java/com/tonic/vitalite/Versioning.java:20-84`, `SelfUpdate.java:28-97`, `base-api/.../util/RuneliteConfigUtil.java:19-57,75-104`, `LauncherVersionUtil.java:18-24,110-140`.

**Rust port signatures:**
```rust
pub fn vita_version_from_manifest(manifest: Option<&[u8]>) -> Result<String, BridgeError>; // null attr handled by caller printing dev line
pub fn live_runelite_version(forced: Option<&str>, bootstrap_url: &str) -> String; // "unknown" on any error after eprintln stack-ish
pub fn latest_vitalite_tag(url: &str) -> Result<String, BridgeError>; // Java IOException messages exact
pub fn release_exists_for_rl(url_base: &str, tag: &str) -> Result<bool, BridgeError>;
pub fn launcher_version(os_name: &str, local_appdata: Option<&str>, appdata: Option<&str>, bootstrap_url:&str, homepage_url:&str, jar_override: Option<&Path>) -> String;
```
**Semantics to mirror exactly:**
- `getRuneLiteVersion`: forced prop non-empty wins; else GET `https://static.runelite.net/bootstrap.json` via URL-stream semantics (UA `Java/<ver>` — Rust sends no UA or `Java/11`? **Decision:** send `User-Agent: Java/11.0.19` to match Temurin 11 default), lines concatenated **without** newlines, `.version` string; any exception → eprintln + `"unknown"`. No timeouts in original.
- `getLatestVitaLiteReleaseTag`: GET `https://api.github.com/repos/Tonic-Box/VitaLite/releases/latest`, connect timeout 30s, request timeout 30s, redirect NORMAL, headers `User-Agent: VitaLite-Versioning/1.0`, `Accept: application/vnd.github.v3+json`; non-200 → `IOException("GitHub API request failed: HTTP {code}")`; Interrupt → `IOException("Request was interrupted")` (Rust: map aborted client to same); parse `tag_name` (missing → runtime error propagates; Rust returns `java.lang.NullPointerException` message-empty BridgeError).
- `SelfUpdate.checkAndUpdate` (`SelfUpdate.java:44-76`): prints `Live RuneLite version: …`, `Current VitaLite version: …`; `equals` (not startsWith) → false; else GET `{base}/tags/{live}` UA `VitaLite-Updater/1.0`, Accept v3+json, 30s/30s, status==200 → `showUpdateAvailableDialog(cur,live,false)` ✓true; else `showWaitForUpdateDialog(live)` false. Any exception → `showOutOfDateDialog()` then throw `IOException("Update check failed: {msg}")`.
- `SelfUpdate` dialogs (`SelfUpdate.java:99-185`) stay Java (see `startup-host`).
- `LauncherVersionUtil.getLauncherVersion` (`LauncherVersionUtil.java:25-33,41-108`): **static-init trap** — `DEFAULT_VERSION = RuneliteConfigUtil.getRuneLiteVersion()` runs on first class use even when jar read succeeds; Rust `launcher_version()` must call `live_runelite_version` once up front and use as fallback. Jar path: os contains `mac` → `/Applications/RuneLite.app/Contents/Resources/RuneLite.jar`; contains `win` → `%LOCALAPPDATA%\RuneLite\RuneLite.jar`, else `%APPDATA%` parent + `Local`; else `""`. Extract: entry `net/runelite/launcher/launcher.properties`, first trimmed line starting `runelite.launcher.version=` → remainder trimmed; entry missing/eof → DEFAULT; IOException → stderr `Failed to read RuneLite version: {msg}` + DEFAULT.
- `getLauncherVersion` scrape fallback (`RuneliteConfigUtil.java:75-104`): GET `https://runelite.net`, UA `Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36`, follow redirects, concat lines no newline, regex `https?://[^\"'\s]+\.jar` first match; null→`"2.7.1"`; else `split("download/")[1].split("/")[0]` (Java split semantics: trailing empties dropped, `[1]` may throw → caught, eprintln, `"2.7.1"`).

**Seam:** `VersioningSeam` methods `manifestVersion(byte[] manifestOrNull)`, `liveVersion(String forcedOrNull, String url)`, `latestTag(String url)`, `releaseExists(String base,String tag)`, `launcherVersion(String osName,String localAppData,String appData,String jarPathOrEmpty)` → JSON `{value,stdout:[],stderrFirstLine,exceptionClass,exceptionMessage}`. Local HTTP test server (generator) serves bootstrap/latest/tags/homepage variants: 200, 404, 500, malformed JSON, missing fields, redirect. Real inputs: none on disk needed; canned HTTP fixtures are the point.

---

## Unit: `bootstrap-updater` — PRE-JVM

**Sources:** `src/main/java/com/tonic/bootstrap/RLUpdater.java:40-194`, beans `src/main/java/com/tonic/bootstrap/beans/{Bootstrap,Artifact,Diff,Platform,Update}.java`, `src/main/java/com/tonic/util/HashUtil.java:11-32`.

**Rust:**
```rust
pub struct BootstrapJson { pub version: Option<String>, pub artifacts: Vec<ArtifactJson> }
pub fn platform_matches(os: &str, arch: &str, platforms: &[PlatformJson]) -> bool;
pub fn retarget(text: &str, version: &str, target: &str) -> String;
pub fn run_updater(repo_dir: &Path, launcher_version: &str, target_bootstrap: Option<&str>,
                   os_name: &str, os_arch: &str, bootstrap_url: &str) -> Result<bool /*updated*/, BridgeError>;
```
Called by Rust host between `begin` and `launch` (step 6). No JNI native: no Java caller remains (`RLUpdater.run`/`main` deleted at cutover; only `Main.java:73` called it).

**Mirror exactly:**
- `properties` = only `{runelite.launcher.version: launcher_version}` (`RLUpdater.java:47-50`); `Properties.fetch()` is commented out dead code — do not fetch launcher.properties/build.gradle (`Properties.java`/`GradleUtils.java` deleted).
- Client: follow redirects ALWAYS, connect timeout 15s (`RLUpdater.java:52-55`); per-request timeout 30s, `User-Agent: RuneLite/{launcherVersion}`.
- Fetch `https://static.runelite.net/bootstrap.json`; non-200 → `IOException("Failed to fetch bootstrap JSON (status={code})")`. On fetch `IOException`: if `hasJars()` (dir exists && any `*.jar`) → stderr `Warning: Could not check RuneLite for updates ({e}). Starting with the files already downloaded.` and return; else rethrow. (`hasJars` listing failure replaces the error.)
- `target = forced (cli targetBootstrap) if non-null non-empty else bootstrap.version`.
- Expected set: artifacts filtered by `platformMatches` (`RLUpdater.java:179-194`: null/empty platform array → true; else any platform with name null-or-eqIgnoreCase(currentOS) && arch null-or-eqIgnoreCase(currentArch)). `currentOS`: os.name lower contains `win`→`win`, `mac`→`macos`, `linux`→`linux`, else `unknown` (check order win,mac,linux). `currentArch`: contains `amd64|x86_64`→`x64`, elif contains `x86`→`x86`, elif `aarch64|arm64`→`aarch64`, else `unknown`.
- Retarget (`RLUpdater.java:155-158`): regex `(?<=[-/]){quote(version)}(?=[-./])` replace with target (literal). Applied to name and path. `hash = (newName==oldName) ? art.hash : null`.
- Delete sweep over `Files.list(REPOSITORY_DIR)` (OS order): delete file if not in expected, or hash non-null and `!hash.equalsIgnoreCase(sha256(file))`. `delete()`: stdout `Deleted: {name}`; IOException → `IOException("Could not delete {name} to update RuneLite, as another client still has it open; close every VitaLite client and start again")` (cause chained).
- Download sweep over expected values — **Java `HashMap` iteration order trap**: Rust must iterate in simulated `java.util.HashMap` bucket order (default capacity 16, load 0.75, resize doubling; key hash = `String.hashCode` spread `h^(h>>>16)`; bucket = `(cap-1)&hash`; iteration bucket-ascending, chain insertion order). Implement a tiny Java-HashMap-order simulator keyed insertion-sequence from `bootstrap.artifacts` array order. For each missing: stdout `Downloading {name}`; GET `art.path` (same UA/timeout); non-200 → `IOException("Failed to download {url} (status={code})")` (no `.part` created); stream to `{name}.part` in repo dir; sha256 mismatch (hash non-null) → delete `.part`, throw `IOException("Hash mismatch for {name} (expected {hash}, got {actual})")`; else atomic-ish `Files.move(REPLACE_EXISTING)` (no ATOMIC_MOVE flag in original — plain replace) to final.
- Final stdout: updated ? `Repository updated to RuneLite {target}!` : `Repository is up to date!`.
- Unused bean fields (`size`, `diffs`, all `clientJvm*`/`launcherJvm*`, `updates`, env maps in `beans/Bootstrap.java:11-33`) are parsed-and-ignored; Gson leniency: unknown fields ignored, missing `artifacts` → null → NPE at `getArtifacts()` iteration (Rust: BridgeError `NullPointerException`).
- `HashUtil.computeSha256`: 8192-byte chunks, lowercase hex `%02x`; any exception → `RuntimeException(cause)` (Rust: BridgeError `java.lang.RuntimeException` with cause message). Unreadable file during delete-sweep hashing aborts with that (not the delete-lock message).

**Seam:** `RLUpdaterSeam` (module `src`): `platformMatches(String os,String arch,String platformsJson)`, `retarget(String,String,String)`, `runScenario(String repoDir,String launcherVersion,String targetOrNull,String os,String arch,String bootstrapUrl)` → JSON `{updated,stdout:[],exceptionClass,exceptionMessage,files:[{name,sha256}]}`. Generator: temp repo dirs pre-seeded (empty, stale jar, wrong-hash jar, locked-file case skipped on Windows CI), local HTTP server serving bootstrap.json + artifact bytes (incl. `.part` leftover, hash-mismatch download, retargeted forced version, platform-filtered artifacts).

---

## Unit: `options-parser` — PURE

**Sources:** `base-api/src/main/java/com/tonic/util/optionsparser/OptionsParser.java:23-150`, `annotations/CLIArgument.java:9-13`, `base-api/src/main/java/com/tonic/VitaLiteOptions.java:13-110`.

Java classes **stay** (binary-compatible `Static.getCliArgs()` singleton, `Static.java:31`; external plugins read getters: e.g. `TMouseHookMixin` `isDisableMouseHook`, `GameManager` `isAutoEnterGame`). Rust port exists only for pre-JVM decisions (`runInjector`, outdated-branch parse side effects). Authoritative parse remains Java in `begin`.

**Rust:**
```rust
pub struct VitaLiteOptionsState { pub rsdump: Option<String>, pub no_plugins: bool, pub incognito: bool,
  pub safe_launch: bool, pub min: bool, pub no_music: bool, pub proxy: Option<String>, pub port: Option<String>,
  pub disable_mouse_hook: bool, pub legacy_login: Option<String>, pub jagex_login: Option<String>,
  pub run_injector: bool, pub target_bootstrap: Option<String>, pub world: i32, pub auto_enter_game: bool }
pub enum ParseOutcome { Ok{past_thru: Vec<String>}, Help, BadInt{option:String,value:String} }
pub fn parse_options(args: &[String], emit_side_effects: bool) -> (VitaLiteOptionsState, ParseOutcome, Vec<String> /*stdout lines*/, Vec<String> /*stderr lines*/);
```
Defaults (`VitaLiteOptions.java:18-103`): all refs null except `autoEnterGame=true`, `world=-1`, booleans false. `incognito` has `@Getter(AccessLevel.NONE)` — no getter; field exists, settable via parse only.

**Exact parser semantics** (`OptionsParser.java:28-99`):
- Field map from `getDeclaredFields()` of concrete class only, `@CLIArgument.name()`→Field; duplicate names: last in reflection (declaration) order wins.
- `-help`/`--help` exact token anywhere (checked before dash test, `OptionsParser.java:42-46`) → `help()` then exit 0. `help()` (`:102-112`) prints `Usage: java -jar VitaLite.jar [options]`, `Options:`, then per annotated field with non-blank description, in declaration order: `  {-|--}{name}: {description}` (`-` if boolean else `--`).
- Token not starting `-` → silently skipped (dropped, not passthru).
- Name = token minus 1 dash if starts `-`, 2 if `--` (`---x` → name `-x`). First `=` splits value (may be empty).
- `nextIsValue` = no `=` value && next token exists && next does **not** start with `-` (so `--world -1` does not consume `-1`).
- Unknown field → passthru push token; if `nextIsValue` consume next into passthru too.
- Boolean field: if `nextIsValue` and next eqIgnoreCase `true|false` consume as value; set `value ?? "true"` via `Boolean.valueOf` (anything but `true` → false, e.g. `--min=banana` → false, `--min` → true).
- Non-boolean: consume next if `nextIsValue`; if value still null → stderr `Option --{name} needs a value and was ignored.`, field unchanged, continue.
- `setFieldValue`: String verbatim; int/Integer `Integer.valueOf` (`+5`, `-0`, leading zeros OK) → NumberFormatException → stderr `Option --{name} needs a whole number, not '{value}'.` + **exit 1**; boolean `Boolean.valueOf`; other types silently ignored (none exist).
- End: for each passthru stdout `Passing to RL: {arg}`; return passthru array (this becomes RuneLite args, minus consumed known options and bare tokens).
- Pre-JVM Rust use: `emit_side_effects=false` when merely deciding (proceed paths — Java re-parse prints once, logged); `=true` in outdated branches (prints unlogged, exits honored pre-JVM) and for direct-safeLaunch decision parse (prints go to tee; Help/BadInt exit directly without creating JVM — log contents identical to original child-JVM parse).

**Seam:** `OptionsParserSeam`: `String parseScenario(String argsJson)` → JSON `{fields:{…},pastThru:[],stdout:[],stderr:[],exit:IntOrNull}` — original `System.exit` in help/bad-int makes in-process recording impossible; generator runs seam main per case in fresh JVM (same pattern as `startup-host`) **or** seam catches via `SecurityManager`-free trick: use a `System.exit` trap by running parse in-process under a custom `Runtime` shutdown hook can't intercept `exit()`… therefore **fresh-JVM-per-case recording** is the specified mechanism. Cases: all field forms, `=`, `--opt=`, `--opt val`, `--world -1`, `--world=-1`, `--min yes`, `--min=false`, unknown with/without value, bare tokens, `-help` mid-list, bad int, `--targetBootstrap=` (empty), duplicate option (last wins).

---

## Unit: `log-tee` — PRE-JVM (fd-level)

**Sources:** `base-api/src/main/java/com/tonic/logging/{LogFileManager,TeeOutputStream,TimestampedOutputStream}.java`.

**Rust:** installed before JVM creation in direct mode, and before `begin` in child mode — Rust dups real stdout/stderr fds, creates two pipes, spawns a writer thread per stream (or one thread with `poll`), writes console bytes verbatim to saved fd, and line-timestamps into the log file. Rust's own log-phase prints (updater/artifacts/patches) go through the same writer directly (never via fd 1, avoiding double). Java `System.out/err` writes land on pipe → timestamped copy. At child-mode version gate (pre-tee) prints go straight to console (mirrors unlogged parent).

**Mirror exactly:**
- Dir `~/.runelite/vitalite/logs` created (`LogFileManager.java:35,55`); failure → stderr `Failed to initialize log file manager: {msg}` + stacktrace, no redirection (Rust: if create/open fails, continue console-only, print same first line to real stderr).
- File name: `vitalite-{yyyy-MM-dd}.log`, rotation suffix `vitalite-{date}-{rotationIndex}.log` when index>0 (`:86-93`). Append mode.
- Buffering: `BufferedOutputStream(file,8192)` under timestamp filter (`:65`).
- Timestamp: `[yyyy-MM-dd HH:mm:ss] ` local time, prefix only at line start, emitted lazily before first byte of a line (`TimestampedOutputStream.java:18-43`); `\n` rearms; `\r` alone does not; zero-length writes emit nothing; multi-byte writes are processed byte-by-byte in original (observable only via interleaving of two streams sharing one file — Rust: single writer thread serializes both streams into one file buffer, preserving per-line atomicity approximately; note deviation risk under concurrent out+err line interleaving).
- Tee order: primary (console) first, then secondary (file) (`TeeOutputStream.java:19-37`); console exception suppresses file write for that call (Rust: ignore-write-errors to file after console success; if console fails, drop that chunk's file write).
- Streams are UTF-8 `PrintStream(...,false,UTF_8)` — Rust writes raw bytes through (Java already encoded).
- Maintenance every 1s (initial delay 1s, fixed rate, daemon thread `LogFileManager-Flush`, `:96-115`): flush out+err (→ flush file buffer), then rotation check: date changed → `rotationIndex=0`, rotate; else if `fileChannel.size() > 10*1024*1024` → `rotationIndex++`, rotate (`:117-131`). **Trap:** size check uses channel size including previously appended content; index never resets except on date change. Rotate: flush, open new file (closes old), rebuild tee/timestamp wrappers — note original creates **new** `TimestampedOutputStream` (fresh line-start state) on rotation; Rust resets line-start flags on rotate too.
- Shutdown (JVM shutdown hook, `:60,140-165`): stop scheduler, flush, restore original streams, close file. Rust equivalent: flush+close on `process::exit` paths we control and via `libc::atexit`/ctrlc-lite hook; `System.exit` from Java terminates process — register atexit flush. Prints after restore go console-only untimestamped (only reachable during late shutdown hooks).

**Rust port fns:** `pub fn log_file_name(date: NaiveDate, rotation: u32) -> String; pub fn timestamp_prefix(...) -> String` (pure, seam-tested); IO shell not seam-recorded (fd behavior verified by integration run: launch, print known lines incl. no-trailing-newline and `\r\n`, compare log file lines modulo timestamps).

**Stays Java:** `LogFileManager/TeeOutputStream/TimestampedOutputStream` classes (compat; `initialize()` no-ops when `vitalite.log.tee=rust`).

---

## Unit: `artifact-loader` — JVM-DATA

**Sources:** `src/main/java/com/tonic/util/ArtifactReader.java:14-115`, `src/main/java/com/tonic/model/{Libs,Artifact}.java`, `src/main/java/com/tonic/util/RuneliteConfigUtil.java:19-26(fetchUrl/fetchGamePack)`, `Main.loadArtifacts:110-137`.

**Rust:**
```rust
pub struct CertOwner { pub class_name: String, pub jar_url: String, pub ders: Vec<Vec<u8>> }
pub struct LoadedLibs { pub jar_urls: Vec<String>, pub runelite: Vec<(String, Vec<u8>)>,
    pub gamepack: Vec<(String, Vec<u8>)>, pub certs: Vec<CertOwner> }
pub fn load_artifact_maps(repo_dir: &Path, forced_version: Option<&str>, gamepack_override: Option<&Path>)
    -> Result<LoadedLibs, BridgeError>;
pub fn file_url_for_jar(path: &Path) -> String; // Java File.toURI().toURL()
```
`other` bucket is **not** transferred: original loads it, runs `SignerMapper.map()` over it, then `releaseOther()` clears it before classloading (`Main.java:75-76`, `Libs.java:42-45`). Rust keeps `other` only internally for signer scan, drops before transfer.

**Mirror exactly:**
- Repo listing (`Main.java:112-130`): files ending `.jar` and **not** containing `guice`, `javax`, `guava`, `logback-core`, `logback-classic`, `slf4j-api` (substring, case-sensitive). `listFiles` null (dir missing/unreadable) → `throw new Exception()` (no message) → catch prints stacktrace + `System.exit(0)`. Rust host maps this failure to exit-0 path (§Exit).
- Per jar in listing (OS) order: open verified `JarFile(file,true)`; iterate entries zip order; skip dirs; **read every entry fully** (triggers signature verification); only `.class` entries kept: name = entry.replace('/','.') minus last 6 chars. Bucket: `startsWith("net.runelite")` → runelite else other. If `entry.getCertificates()!=null`: record `classCerts[class]=certs`, `urls[class]=jarUrl`. Later jars overwrite earlier per class (maps). Per-jar `IOException` → stderr `Error reading JAR from URL: {url} - {msg}`, continue with next jar. **SecurityException (bad signature) is not caught** (runtime) → propagates → exit-0 path (`loadArtifacts` catch). Rust: zip+PKCS#7 verification failures on signed jars → BridgeError `java.lang.SecurityException` with `Invalid signature …` message (exact text from seam recording of a tampered real jar).
- Certs: Rust parses signed-jar structures itself: `META-INF/*.SF` digest of entry vs manifest, `*.RSA/*.DSA/*.EC` PKCS#7 signer certs (DER). For each class entry, cert chain = certs of the signature block that verifies it, in PKCS#7 order (matches `JarEntry.getCertificates()` ordering for the common single-signer case; multi-signer divergence is a recorded trap).
- Gamepack (`ArtifactReader.java:91-111`): fetch jar from `https://repo.runelite.net/net/runelite/injected-client/{ver}/injected-client-{ver}.jar` where `ver = forced.runelite.version` sysprop (set in `begin`) else live bootstrap version. Entries: non-dir, name ends `.class`, **no `/` in name** (top-level only). No certs/urls recorded for gamepack classes. Any failure propagates (exit-0 via `loadArtifacts`).
- `jar_url`: Java `file.toURI().toURL()` — absolute path, percent-encoded (spaces `%20`, non-ASCII UTF-8 %-encoded), Windows drive form `file:/C:/…`. Rust `url` crate `from_file_path` matches for ASCII; seam-verify with space-in-path case.

**Bulk transfer (one-time, startup):** Java `NativeStartup.installLibs(...)` signature in `launch` params above; `HostedMain.launch` builds Java `Libs` via new factory preserving `Artifact` map type `HashMap<>(16,0.5f)` (`Artifact.java:8-10`) and `Libs` fields (`Libs.java:14-19`): runelite/gamepack buckets from parallel name/bytes arrays; `classCerts` built with `CertificateFactory.getInstance("X.509")` per DER (`CertificateException` propagates as-is); `urls` from cert owners. `Libs.gamepackByName/classByName/release` (`Libs.java:24-40`) stay Java synchronized methods on these maps. No `long` handle — Java objects own data after transfer; Rust drops copies. Thread: host `main` thread in `launch`.

**Dev mode (`-runInjector`):** transfer **unpatched** maps; `Injector.patch()`/`RLInjector.patch()` then mutate Java `Libs` maps in place exactly as today (`Injector.java:30,41,77`; dev-only `gamepackClean` bucket filled Java-side). Prod patches applied Rust-side pre-transfer (§`patch-applier`).

**Stays Java:** `RLClassLoader` entirely (signed-jar re-read for blacklisted classes `RLClassLoader.java:132-157`, `defineClass`, protection domains from transferred certs/urls `:218-229`, embedded `api.jarData` temp-file extraction `:27-49`, proxy classes). `ProxyClassBuilder/ProxyClassProvider` stay Java (ASM generation, one static map `ProxyClassProvider.java:9-16`; called from `loadClass`).

**Seam:** `ArtifactLoaderSeam` (module `src`): `String loadScenario(String repoDir, String forcedVersionOrNull, String gamepackJarPathOrNull)` → JSON `{jarUrls:[],runelite:{name:sha256},gamepack:{name:sha256},certs:[{class,jarUrl,derSha256:[]}],stdout:[],exceptionClass,exceptionMessage}`. Real inputs: copy of `~/.runelite/vitalite/repository2/*.jar` (current machine has none fully populated — generator must first run original `RLUpdater` in dev JVM or copy from a machine that has; fallback: use jars under `~/.gradle` runelite artifacts if present). Synthetic jars: unsigned jar with `net.runelite.`+other+duplicate classes, jar with spaces in path, tampered signed jar (flip byte in a real signed class entry), filtered-name jars (`guice-…jar` etc.), gamepack jar override with nested+top-level classes.

---

## Unit: `patch-applier` — PRE-JVM

**Sources:** `src/main/java/com/tonic/patch/PatchApplier.java:27-125`, `BytecodePatcher.java:43-53` (apply only), `PatchGenerator.java:115-180` (dev write, stays Java).

**Rust:**
```rust
pub fn apply_patches(maps: &mut LoadedLibs, patches_zip: &[u8], repo_dir: &Path) -> Result<(u32,u32), BridgeError>;
pub fn bspatch(old: &[u8], diff: &[u8]) -> Result<Vec<u8>, BridgeError>; // jbsdiff format
```
Init stdout `[PatchApplier] Streaming patches from resources...`. `patches.zip` bytes: embedded into Rust exe at build from `src/main/resources/com/tonic/patches.zip` (same tree the Java resource `com/tonic/patches.zip` came from, `PatchApplier.java:40` via `VitaLite.class.getResourceAsStream`). If resource absent in Java original → `RuntimeException("patches.zip not found in resources. Run with --runInjector to generate patches.")` (Rust: same BridgeError if embedded bytes empty-marker).

**Mirror exactly:** stream zip entries sequentially; `metadata.properties` → `java.util.Properties.load` then `checkVersion(getProperty("runelite.version"))`: `repositoryVersion()` = the single `client-*.jar` version in repo dir (exactly one `client-<v>.jar`, else null); mismatch (both non-null) → `IllegalStateException("patches built for RuneLite {built}, found RuneLite {found}")` — entries before metadata in stream order have already been applied (streaming trap; in practice generator writes metadata first, `PatchGenerator.java:145-152`). Other entries: read diff fully; `extractClassName`: substring after first `/`, **all** literal `.diff` occurrences removed (`String.replace`), `/`→`.` (`PatchApplier.java:119-124`). Prefix `gamepack/` → gamepack bucket, `runelite/` → runelite bucket; missing original → stderr `[PatchApplier] Warning: No original bytecode for {class}` and continue (count not incremented); other prefixes silently ignored. Apply via bsdiff (`io.sigpipe:jbsdiff:1.0`, `build.gradle.kts:245`): `Patch.patch` errors → `RuntimeException("Failed to apply diff")` (cause chained, msg exact). Replace entry in map. Final stdout: `[PatchApplier] ✓ Applied {g} gamepack patches, {r} runelite patches`. Dev mode: never called; `BytecodePatcher.createDiff` + `PatchGenerator` stay Java for `-runInjector` regeneration.

**Seam:** `PatchApplierSeam`: `String applyScenario(String repoDir, String patchesZipPath)` → JSON `{gamepackApplied,runeliteApplied,stdout,stderr,exceptionClass,exceptionMessage,resultSha:{name:sha256}}` against temp maps loaded from fixture jars. Edge: version mismatch, metadata-second ordering, missing original, unknown prefix, corrupt diff, `.diff` inside class name (`com.x.diff.Y.diff` → `com.x.Y`).

---

## Unit: `signer-mapper` — PURE

**Sources:** `src/main/java/com/tonic/util/asm/SignerMapper.java:15-80`.

**Rust:**
```rust
pub fn signer_blacklist(runelite: &[(String,Vec<u8>)], gamepack: &[(String,Vec<u8>)], other: &[(String,Vec<u8>)])
    -> Result<Vec<String>, BridgeError>;
```
Initial set (insertion order): `net.runelite.api.hooks.Callbacks`, `net.runelite.client.callback.Hooks`. Then scan maps in order **runelite, gamepack, other** (HashMap iteration order in original — scan order affects only which malformed class errors first; resulting set order-insensitive). Per class: parse with ASM `EXPAND_FRAMES` semantics (`ClassNodeUtil.toNode(byte[])`, `ClassNodeUtil.java:135-148`) — Rust needs only: constant pool (to resolve `java/lang/Class.getSigners` and field desc), method `Code` bytecode instruction stream. Rule (`SignerMapper.java:59-75`): for each `INVOKEVIRTUAL` with owner `java/lang/Class`, name `getSigners`: take instruction two positions earlier in method instruction list; if it's a `FieldInsnNode`, class = `Type.getType(field.desc).getClassName()` (internal→binary name; array desc → component rendering per ASM `Type.getClassName`) → add. Desc like `Lnet/runelite/api/Client;` → `net.runelite.api.Client`. Null previous (`getPrevious()` chain) → original NPEs (`NullPointerException`, uncaught → exit 1); <2 instructions before → same. Rust mirrors: BridgeError `NullPointerException` empty msg.
Errors: malformed class bytes → ASM throws (e.g. `IllegalArgumentException`/AIOOBE) → propagates uncaught in `Main` → exit 1 (Rust BridgeError with seam-recorded class/msg for the fixture). Transfer: `String[]` into `SignerMapper.installBlacklist(String[])` (new package-private Java setter; `shouldIgnore` unchanged, `SignerMapper.java:20-22`). In dev mode same Rust-computed set (original computed pre-injector too, `Main.java:75`).

**Seam:** `SignerMapperSeam`: `String scanScenario(String jarPath)` → JSON `{blacklist:[sorted],exceptionClass,exceptionMessage}` over fixture jar classes (real repo jars + synthetic ASM-generated classes: getSigners after GETSTATIC field, after non-field insn, at method start (NPE case), array-type field desc).

---

## Scope A — Exit paths (host must mirror)

| Path | Where | Code | Rust host action |
|---|---|---|---|
| Help printed | `OptionsParser.java:36-40` | 0 | Java `System.exit` in-process (begin) or Rust direct-exit pre-JVM (options unit rules) |
| Bad int option | `OptionsParser.java:132-136` | 1 | same |
| Outdated branch 1/2 | `VitaLite.java:55-69` | 0 (normal return) | print warnings, dialog via temp JVM, `process::exit(0)` |
| Child spawned (orig parent) | `VitaLite.java:30` | 0 | **removed** (in-process) |
| Parent catch-all `Exception` | `VitaLite.java:31-33` | 0, stacktrace to stderr | version-gate-phase errors: eprintln stacktrace-formatted, exit 0 |
| `!isSafeLaunch` in Main | `Main.java:46-50` | 0 | Java in `begin` |
| `loadArtifacts` any exception | `Main.java:133-136` | 0, stacktrace | Rust artifact phase: eprintln to log, flush tee, exit 0 |
| `RLUpdater` throws (no jars / hash mismatch / delete-locked) | `Main.java:73` uncaught | 1 | Rust: `Exception in thread "main" {class}: {msg}` to stderr(logged), exit 1 |
| `PatchApplier` version mismatch / missing zip / bad diff | uncaught | 1 | same emulation |
| `SignerMapper` parse/NPE | uncaught | 1 | same |
| Proxy verify `IllegalStateException` | `SocksProxyUtil.java:92-118` via `begin` | 1 | Java throws across JNI → Rust clears, prints uncaught form, exit 1 |
| Bad `--launcherCom` port number | `Main.java:103` uncaught | 1 | Java in `launch` throws → same |
| `RLClassLoader` define failure | `RLClassLoader.java:184-187` | 0 | stays Java |
| `Install.loadBuildIns` missing `plugins.jarData` | `Install.java:40-43` | 1 | stays Java |
| `ClassNodeUtil.toBytes` failure (dev) | `ClassNodeUtil.java:97-100` | 1 | stays Java |
| Patches.zip write failure (dev) | `Main.java:94-96` caught | continue | stays Java |
| Uncaught `Error` anywhere | JVM | 1 | Rust: print + exit 1 |

**Stays Java (Scope A) — one line each:** `VitaLiteOptions`/`OptionsParser` (binary compat, §above) · `Static` (singleton holder) · `LogFileManager` trio (compat shim) · `JvmParams`/`OS`/`HardwareAccelerationMode` (System props) · `Install` (Guice + embedded jar extraction) · `RLClassLoader`, `ProxyClassBuilder/Provider` (classloading/ASM) · `PatchGenerator` dev capture (ASM injector coupling) · `SelfUpdate` dialogs (Swing) · `AutoLogin`/`WorldSetter`/`CatFacts`/`LauncherCom`/`CacheClient` (Netty JS5, no startup caller in scoped files; trivial one-time) · `JdkVersionUtil`/`Properties`/`GradleUtils` (**dead**: only referenced by commented-out fetch and unused util; delete at cutover).

---

# Scope B — Auth / profiles / hub / config

## Unit: `jagex-auth` — JVM-DATA

**Sources:** `plugins/.../profiles/jagex/{JagexLogin,JagexAuthClient,JagexAccounts,JagexLoginException,JagexAuthException}.java`, `model/JagCharacter.java`; callers: `panel/JagexSignInDialog.java` (worker + `login.await(this::openBrowser,TIMEOUT)`, cancel button → `login.cancel()`), `panel/ProfilesRootPanel.java:52` (`new JagexAccounts(profiles,new JagexAuthClient())`), `panel/JagexAccountCard.java` (refresh/sign-in-again flows via `JagexAccounts`).

**Bridge (`NativeJagex`, called from kept Java façades `JagexLogin`/`JagexAuthClient`):**
```java
public static native long authClientNew(String baseUrl);
public static native void authClientClose(long handle);
public static native String[] createSession(long handle, String idToken);   // {"",sessionId} | {kind,httpStatus,message}
public static native String[] listCharacters(long handle, String sessionId); // {"",name,id,name,id…} (null name allowed) | {kind,httpStatus,message}
public static native String buildAuthorizeUrl(String state, String nonce);
public static native String randomToken(int numBytes);
public static native long loginNew(int port, String state, String nonce);    // binds; throws java.net.BindException
public static native String[] loginPoll(long handle, long timeoutMs);        // {"",idToken} | {kindName,"",message}
public static native void loginCancel(long handle);
public static native void loginClose(long handle);
```
Kinds: `REJECTED|UNREACHABLE|CLOUDFLARE` (auth) / `JagexLoginException.Kind` names (login). Java façades reconstruct `JagexAuthException` via its factories (`JagexAuthException.java:24-50`) and `JagexLoginException(Kind)` — those classes stay Java unchanged. Handles: Rust registry `Mutex`; auth client handle owns cookie jar; login handle owns listener+cancel flag. Threads: poll blocks SwingWorker thread; cancel from EDT. Rust port:
```rust
pub fn create_session(c: &mut AuthClient, id_token: &str) -> Result<String, AuthError>;
pub fn list_characters(c: &mut AuthClient, session_id: &str) -> Result<Vec<(Option<String>,String)>, AuthError>;
pub fn is_challenge(status: u16, cf_mitigated: Option<&str>, body: &str) -> bool;
pub fn build_authorize_url(state: &str, nonce: &str) -> String;
pub fn login_poll(l: &mut LoginAttempt, timeout_ms: u64) -> Result<String, LoginError>; // port.rs internal loop
```

**Loopback (`JagexLogin.java:29-213`) exact:** endpoint `https://account.jagex.com/oauth2/auth`, client_id `1fddee4e-b100-4f4e-b2b0-097f9088f9d2`, port 80 default. Authorize URL: `?response_type=id_token+code&client_id={id}&nonce={percentEncode(randomToken(48))}&state={percentEncode(randomToken(12))}&prompt=login&scope=openid+offline`; token = base64url-no-pad; percent-encode = RFC3986 unreserved pass-through, else `%02X` uppercase (`:200-213`). Await order: bind loopback (reuse addr) → if cancelled throw CANCELLED → invoke openBrowser **once listening** → up to **12** connections, each `accept` with remaining-deadline socket timeout → serve. Rust split preserves this: `loginNew` binds, Java opens browser, `loginPoll` accepts/serves. Serve (`:158-175`): accepted socket read timeout 5s, read first line ISO-8859-1, path = target before `?`; if starts `/capture` write DONE_PAGE else SHIM_PAGE (exact byte strings `:37-44`), flush, close; capture→parse query. Checked (`:147-156`): `error` param present (any value) → AUTHORIZATION_DENIED; state mismatch → STATE_MISMATCH; missing/empty `id_token` → NO_ID_TOKEN. Budget exhausted/deadline → LOOPBACK_TIMEOUT (`:113`). `parseQuery` (`:177-189`): split `&`, skip pairs with `eq<=0`, URL-decode UTF-8 (`+`→space; invalid `%` → raw segment kept). `targetOf`: requestLine.trim() (chars ≤ U+0020) split `" "`, token[1] or `/`. Cancel: flag + close listening socket; accept `SocketException`+cancelled → CANCELLED. `BindException` → PORT_IN_USE. Java wrapper keeps pre-bind/post-bind cancelled checks to preserve the two CANCELLED windows.

**Game-session HTTP (`JagexAuthClient.java:30-175`) exact:** base `https://auth.runescape.com/`, paths `game-session/v1/sessions`, `game-session/v1/accounts` (base forced trailing `/`). Client: HTTP/1.1, connect 10s, request 10s, redirects NORMAL, cookie manager ACCEPT_ALL shared across calls (Cloudflare clearance persists — per-handle jar in Rust). Preset headers set (replace) on every request: UA `Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36`, `Accept: application/json, text/plain, */*`, `Accept-Language: en-US,en;q=0.9`, `sec-ch-ua: "Chromium";v="124", "Not-A.Brand";v="99"`, `sec-ch-ua-mobile: ?0`, `sec-ch-ua-platform: "Windows"`, `Sec-Fetch-Site: same-origin`, `Sec-Fetch-Mode: cors`, `Sec-Fetch-Dest: empty`. createSession: POST, `Content-Type: application/json`, body Gson `{"idToken":"…"}` (Gson default HTML-escaping in `JsonObject.toString`). listCharacters: GET `Authorization: Bearer {sessionId}`.
Response handling (`:104-131`): body decoded UTF-8 (replace malformed). Challenge if `cf-mitigated` header present && trim eqIgnoreCase `challenge` (any status), else status ∈ {403,429,503} && body contains any of `challenge-platform|cf_chl_|Just a moment|/cdn-cgi/challenge|__cf_chl` (case-sensitive) → `cloudflare(status)`. Non-200 → `rejected(status)`: msg `Jagex rejected the request (HTTP {s}): {reason}`, reason 401/403→`the session has expired, sign in again`, 404→`unknown character for this session`, else `the auth service is unavailable`; `isSessionExpired = !cloudflare && (401|403)`. IO failure → `unreachable(msg ?: e.toString)` msg `No reply from the Jagex auth service: {detail}`. Interrupted → `IOException("Interrupted while talking to the Jagex auth service")` + interrupt flag.
Parsing traps (`:133-175`): `new JsonParser().parse(json)` (Gson 2.8.9 lenient reader — accepts comments/single-quotes/unquoted literals; Rust must use a lenient JSON parser or replicate: use `json5`-style lenient parse for these two endpoints). `stringField`: parse error → unreachable(`malformed {what}`); root not object / field null / not primitive / empty string → unreachable(`{what} without a {field}`); numbers/booleans pass via `getAsString` textual form. `parseCharacters`: parse error → unreachable(`malformed accounts reply`); root not array → unreachable(`accounts reply is not a list`); non-object elements **skipped**; `accountId` null/non-primitive → unreachable(`account without an accountId`); `displayName` null/JsonNull → null, else `getAsString` (object/array → `IllegalStateException` uncaught — Rust: BridgeError `java.lang.IllegalStateException`).
`JagexAccounts` merge logic (`JagexAccounts.java:110-140`) **stays Java** (operates on store objects): refresh keeps PINs for still-listed characters, drops vanished, keeps selection if still listed else first/""; signInAgain refuses WRONG_ACCOUNT when current non-empty and no shared character.

**Seam:** `JagexAuthSeam` (module `plugins`): `String sessionScenario(String baseUrl,String idToken)` and `String charactersScenario(String baseUrl,String sessionId)` (also seeds cookie through create-then-list in one scenario), `String challengeScenario(int status,String cfMitigatedOrNull,String body)`, `String loginScenario(int port,long timeoutMs,String requestsJson)` → JSON `{authorizeUrl(normalized: nonce/state values replaced with "<rand>"),idToken,errorKind,requestsServed:[paths],exceptionClass,exceptionMessage}`. Generator: local HTTP server recording method/headers/cookies/body, replying scripted statuses/bodies; loopback client thread issuing `GET /`, `GET /capture?…` with real state harvested from authorize URL. Edge: all challenge markers/statuses, 401/403/404/500, malformed/empty/missing fields, numeric displayName, object displayName, error/state/no-token callbacks, 12-connection budget exhaustion, port-in-use (pre-bind), invalid `%` escapes, cancel-before/during (seam thread calls `loginCancel`).

---

## Unit: `profiles-store` — JVM-DATA

**Sources:** `plugins/.../profiles/session/ProfilesSession.java:41-791`, `data/{Profile,JagexAccount,JagexAccountCharacter,ProfileRef}.java`, `util/{OS,GsonUtil}.java`; callers: `ProfilesPlugin.java:37` (`getInstance()` field), `panel/ProfilesRootPanel.java` (ctor `loadProfilesFromFile()`, all CRUD/login), `panel/JagexAccountCard.java`, `panel/LegacySection.java` (`updateLegacy/removeLegacy`), `plugins/breakhandler/BreakAccount.java:177-182` + `ui/BreakSettingsPanel.java:133-135` (getInstance+load each time).

**Bridge (`NativeProfiles`)** — Java `ProfilesSession` façade kept with identical public API, delegating; Rust owns lists+file+key behind handle mutex (mirrors `synchronized` methods):
```java
public static native long openStore(String absPath);              // key derived internally (device-id)
public static native long openStoreWithKey(String absPath, String base64Key); // seam/testing only
public static native String[] load(long h);   // {loadErrorOr"", migrated01, legacyJson, jagexJson}
public static native String[] getLegacy(long h);                   // {jsonArray}
public static native String[] getJagex(long h);                    // {jsonArray}
public static native String getJagexJson(long h, String label);    // null if absent
public static native String[] getProfileRefs(long h);              // flattened [kind,id,name]*  kind=LEGACY|JAGEX
public static native void checkNewName(long h, String name);       // throws IllegalArgument/State exact msgs
public static native void updateLegacy(long h, String identifier, String profileJson);
public static native boolean removeLegacy(long h, String identifier);
public static native void addJagex(long h, String accountJson);
public static native void updateJagex(long h, String label, String accountJson);
public static native boolean removeJagex(long h, String label);
public static native void closeStore(long h);
```
JSON shapes = Gson output (`GsonUtil.GSON` default builder, `GsonUtil.java:14`): `Profile` field order `identifier,isJagexAccount,username,password,characterName,sessionId,characterId,bankPin` (`Profile.java:12-20`); `JagexAccount`: `label,sessionId,characters,selectedCharacterId` (`JagexAccount.java:16-19`); `JagexAccountCharacter`: `accountId,displayName,bankPin` with **null displayName omitted** (Gson default null-omission — Rust serializer must omit, and parser must treat missing as null vs `""` distinct). Root v2: `{"version":2,"legacy":[…],"jagex":[…]}` (`ProfilesSession.java:564-569`). `login(...)` methods stay Java: they resolve copies then call `LoginService.login` on client thread (`:485-525`).

**File format (`:34-36,657-710`):** `~/.runelite/vitalite/profiles.db`; content = Base64( IV(16 random) || AES/CBC/PKCS5Padding ciphertext ) of UTF-8 JSON, **no trailing newline**; key = Base64(SHA-256(deviceId UTF-8)) (`:773-785`, see `device-id`); fallback key on any exception = Base64(`"DEFAULT_KEY_FALLBACK_1234567890"` bytes) (note: raw bytes, not hashed). Decrypt failures → `RuntimeException("Decryption failed",cause)` → load catches: `loadError = "Couldn't decrypt or read profiles.db: {cause?:e}"`.
**Load (`:201-243`):** clear lists, `migrated=false`; missing file → empty, no error; read `Files.readString` (UTF-8, malformed → IOException path) `.trim()`; empty → empty. Parse decrypted: JSON array → v1 migration; object → v2 read (`version` missing→-1 → `JsonParseException("unknown profiles.db version {v}")`); else `JsonParseException("profiles.db holds neither a list nor an object")`. IOException on read → `loadError="Couldn't read {file}: {msg}"`. Read errors set → **nothing ever saved** (`requireReadable` throws `IllegalStateException("profiles.db could not be read, so it is not changed: {loadError}")`, `:575-581`).
**v2 read (`:527-555`):** `legacy`/`jagex` lists via Gson (null→skip list); null elements skipped; `normalized()`: null strings→`""`, character kept only if `accountId!=null`, unnamed (`displayName` null/empty) → null (`:631-665`).
**v1 migrate (`:557-593`):** Gson `List<Profile>`; normalized each; jagex profiles (`isJagexAccount`) grouped by `sessionId` into `LinkedHashMap` (first-appearance order); non-jagex → legacy in order. Per group: sort members by `identifier.compareToIgnoreCase`; label = first identifier; characters deduped by `characterId` (first in sorted order wins), `characterName` empty→null; `selectedCharacterId` = first character's id (**throws if group produced zero characters — can't happen: group non-empty but all could dedupe… first always added**). `migrated=true`.
**Save (`:595-618`):** build root JSON, encrypt; `createDirectories(parent)`; if `migrated && file exists && !backup.exists` → copy file to `profiles.db.bak` (sibling `fileName+".bak"`); write sibling `profiles.db.tmp`; move `ATOMIC_MOVE|REPLACE_EXISTING`, fallback plain replace on `AtomicMoveNotSupportedException`; `migrated=false` only after success. Callers roll back in-memory change on IOException (`:283-295` etc.) — Rust does mutation+save+rollback atomically inside lock, same observable state.
**Name rules (`:583-607`):** null/blank-trim → `IllegalArgumentException("Enter a name")`; contains `" / "` → `IllegalArgumentException("A name cannot contain \" / \"")`; collision with legacy identifier or jagex label (except self on update) → `IllegalArgumentException("A profile named \"{name}\" already exists")`; missing target → `IllegalArgumentException("No profile named \"{id}\" is stored")` / `("No Jagex account named \"{label}\" is stored")`. `getProfileRefs` order: all legacy (identifier=id=name), then per account per character `ProfileRef.jagex(accountId, entryName)` where entryName = `{label} / {displayName|{No Name} ({accountId})}` (`JagexAccountCharacter.java:32-34`); keys `legacy:{id}`/`jagex:{id}` (`ProfileRef.java:52-54`).

**Seam:** `ProfilesSeam` (module `plugins`, reflection-constructs private ctor `(Path,String)`): `String scenario(String workDir, String base64Key, String scriptJson)` where script = ops (load/check/update/remove/add…) → JSON `{legacy:[],jagex:[],loadError,migrated,exceptionClass,exceptionMessage,backupExists,dbSha256}` (harness decrypts resulting `profiles.db` with key to compare plaintext JSON modulo IV: seam also returns `decryptedPlaintext` by re-loading through a fresh store). Real inputs: copy of `~/.runelite/vitalite/profiles.db` if present on recording machine (else synthetic v1/v2 files encrypted with known test key via seam `encryptWithKey(key,json,iv)` helper — seam-only method using original `Cipher` AES/CBC with injected IV bytes so ciphertext deterministic). Edge: missing/empty/whitespace file, bad Base64, <16-byte payload, wrong key, corrupt padding, v1 array (mixed legacy/jagex, dup characterIds, empty-session group), v2 wrong version, null lists/elements, save-to-readonly-dir (rollback), migrated with pre-existing `.bak`.

---

## Unit: `device-id` — PURE probes + config-backed cache

**Sources:** `base-api/.../model/DeviceID.java:8-101`; live caller only `ProfilesSession.generateAESKey` (`:777`) + commented-out `TDeviceIDMixin` (dead). OS values from `profiles/util/OS.java:3-31`: WIN=1,MAC=2,LINUX=3,UNKNOWN=4 (detect: `win`→1; `mac|darwin`→2; `nix|nux|aix`→3; else 4 — note **different** from `runelite/jvm/OS`).

**Bridge (`NativeIdentity`):**
```java
public static native String vanillaGetDeviceID(int osType);
public static native String getCachedUUID(String identifier);
public static native void writeCachedUUID(String identifier, String uuid);
```
Rust internal (profiles key derivation) calls probe directly, no JNI. Port fns:
```rust
pub fn parse_windows_wmic(stdout: &str) -> String;
pub fn parse_macos_system_profiler(stdout: &str) -> Result<String, BridgeError>;
pub fn parse_linux_machine_id(stdout: &str) -> String;
pub fn vanilla_device_id(os_type: i32, run: &dyn Fn(&[&str]) -> Option<String>) -> String;
```
**Mirror exactly (incl. bugs):**
- Default return `"Unknown"` for osType not 1/2/3 (incl. 4). Initial `deviceId = UNKNOWN_DEVICE_ID = "12345678-0000-0000-0000-123456789012"` (`:9,24`).
- Commands executed via `Runtime.exec(String)` = **no shell**, whitespace-tokenized (`:47`): win `wmic csproduct get UUID`; mac `system_profiler SPHardwareDataType | awk '/UUID/ { print $3; }'` (tokens literally include `|`, `awk`, `'/UUID/`, … — pipe is an argv to system_profiler, not a shell pipe: replicate argv exactly, Rust `Command::new(token0).args(rest)`, no shell); linux `cat /etc/machine-id`. Output read fully line-by-line joined with `\n` (no `waitFor()`).
- Win parse: `output.substring(output.indexOf("\n")).trim()` — first line is header `UUID`, so result is the UUID line trimmed. If result empty or equals UNKNOWN → fallback `windowsProductUuid()` (`:90-100`): `powershell -NoProfile -Command "(Get-CimInstance Win32_ComputerSystemProduct).UUID"`, redirectErrorStream, first non-blank line trimmed, else UNKNOWN.
- Mac parse: `substring(indexOf("UUID: "), indexOf+36).replace("UUID: ","")` (`:66-67`); missing marker → substring(-1,35) throws → caught → stays UNKNOWN.
- Linux parse (`:69-78`): if output len==33 drop last char (assumes newline); if len==32 insert `-` at 20,16,12,8 (sequential inserts → canonical 8-4-4-4-12); else UNKNOWN.
- Any exception → swallowed, current `deviceId` returned (UNKNOWN unless already reassigned). Reader closed in finally; process not waited/killed.
- Cache: `CachedUUID` config file (`DeviceID.java:10`): `getCachedUUID` = `ConfigManager("CachedUUID").getString(identifier)` (null absent); write = `setProperty` (autosaved). These delegate to `config-store` in Rust; Java façade signatures unchanged.

**Seam:** `DeviceIdSeam` (module `base-api`): `String probeScenario(int osType, String fakeStdout)` — seam cannot fake `Runtime.exec`; instead seam methods call the **parse** logic? Parses are inline in `vanillaGetDeviceID`. Seam approach: reflection-free — seam reimplements recording by invoking `DeviceID.vanillaGetDeviceID` on the recording machine for the *live* case (one real input), plus pure-parse cases via seam-side copies extracted by calling private… **Decision:** seam exposes `parseWindows(String)`, `parseMac(String)`, `parseLinux(String)` implemented in seam by duplicating the 3-line algorithms against the original code text (deleted at cutover) — risk noted; preferred alternative: cutover refactor extracts parsers into package-private statics in `DeviceID` *before* recording (behavior-neutral, part of plan). Cases: wmic CRLF multi-line, empty stdout, mac missing marker, mac 36-char boundary, linux 32/33/other lengths, osType 4/0/99.

## Unit: `random-dat` — PURE cache

**Sources:** `base-api/.../model/RandomDat.java:6-23`; caller `src/.../mixins/TRandomDatMixin.java:49,69` (stays Java; 24-byte copy + `System.exit(0)` on exception at `:88` stays Java).

**Bridge (`NativeIdentity`):** `byte[] getCachedRandomDatData(String username)` (null absent), `void writeCachedRandomDatData(String, byte[])`. Backed by `CachedRandomDat` config file, value = Base64 standard with padding. Mirror: `get` is `synchronized` in Java, `write` is **not** (race bug — Rust mutex serializes both; note deviation). Malformed Base64 on read → Java `IllegalArgumentException` propagates (Rust: BridgeError `java.lang.IllegalArgumentException`, message = Java decoder's `Illegal base64 character …` — seam-recorded). Port fn: `pub fn get_random_dat(store:&ConfigStore, username:&str)->Result<Option<Vec<u8>>,BridgeError>`.

**Seam:** `RandomDatSeam`: `String scenario(String configFileContent, String username)` → `{present,base64,length,exceptionClass,exceptionMessage}` over temp `-Duser.home` + copied real `CachedRandomDat` if present; edge: malformed base64, missing key, empty value.

---

## Unit: `totp` — PURE

**Sources:** `plugins/.../authgen/TOTP.java:7-15`; caller `AuthGenPlugin.java:32-39` (Timer 1s, skipped when secret empty — Java stays).

**Bridge (`NativeTotp`):** `public static native String getCode(String secret, long nowMillis);` Java `TOTP.getCode(String)` façade calls with `System.currentTimeMillis()`. Library: `org.jboss.aerogear:aerogear-otp-java:1.0.0` (`build.gradle.kts:240`, `plugins/build.gradle.kts:27`).

**Rust:** `pub fn totp_code(secret: &str, now_millis: i64) -> Result<String, BridgeError>;`
Mirror Aerogear 1.0.0 exactly (verified against upstream source):
- `interval = (nowMillis/1000)/30` with Java truncating division (negative now → toward zero), 8-byte big-endian long challenge (`Hmac.java` ByteBuffer.putLong).
- Key = Base32-decode(secret) per Aerogear `Base32.decodeInternal`: trim (`String.trim`), remove all `-` and `' '` (only those two), strip trailing `=`s (`replaceFirst("[=]*$","")`), uppercase `Locale.US` (ASCII-effectively; non-letters unchanged → illegal), outLen = `len*5/8` (int division), accumulate `buffer` as Java `int` (32-bit wraparound shifts), emit byte when ≥8 bits, **leftover bits ignored**; illegal char → `DecodingException`.
- HMAC-SHA1(key, challenge). Dynamic truncation: offset = hash[19]&0xf; binary = ((h[o]&0x7f)<<24)|((h[o+1]&0xff)<<16)|((h[o+2]&0xff)<<8)|(h[o+3]&0xff); code = binary % 1_000_000; format `%06d`.
- Failure behavior (bug): Aerogear `hash()` catches `NoSuchAlgorithmException|InvalidKeyException|DecodingException`, prints stacktrace (stderr), leaves `hash=new byte[0]` → `bytesToInt` accesses `hash[-1]` → `ArrayIndexOutOfBoundsException` propagates out of `TOTP.getCode` (Lombok `@SneakyThrows` passes runtime through). Empty decoded key: `SecretKeySpec` throws `IllegalArgumentException("Empty key")` — **not** caught (only InvalidKeyException is) → propagates as-is. Rust: reproduce both: decode-failure → eprintln (Java stacktrace form approximated) + BridgeError `java.lang.ArrayIndexOutOfBoundsException`; empty key → BridgeError `java.lang.IllegalArgumentException` msg `Empty key`.

**Seam:** `TotpSeam` (module `plugins`): `String codeAt(String secret,long nowMillis)` builds Aerogear `Totp(secret, Clock{override getCurrentInterval})` → JSON `{code,exceptionClass,exceptionMessage}` (stderr stacktrace captured separately by harness, not gated). Cases: RFC test vectors (secret ASCII `"12345678901234567890"` → Base32 `GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ`), lowercase secret, spaces/dashes in secret, padding `=`, illegal char (`1`,`8`,`!`), empty secret, len<8 secret, now at interval boundaries (29_999/30_000), negative nowMillis.

---

## Unit: `config-store` — JVM-DATA

**Sources:** `base-api/.../services/ConfigManager.java:26-345`, `util/config/{ConfigFactory,ConfigProxyHandler,VitaConfig,ConfigGroup,ConfigKey}.java`, `util/ClientConfig.java`; library `org.apache.commons:commons-configuration2:2.8.0` (`base-api/build.gradle.kts:28`). Users: `Static.vitaConfig` (`VitaLiteOptions` file, `Static.java:27`), `DeviceID`/`RandomDat`/`BankCache` (`CachedBanks`, `api/.../BankCache.java:93`), `BreakHandler` (`api/.../breakhandler/BreakHandler.java:34`), trajectory configs via `ConfigFactory.create` (`TrajectoryGenerator.java:41` etc.).

**Bridge (`NativeConfig`):** Java `ConfigManager` façade kept 1:1 (all public methods incl. `<T> getProperty(String,Class)`, `getCollection`, `ensure`, group overloads concatenating `group+key`). Handle = Rust store mutex:
```java
public static native long openConfig(String vitaDir, String configName);
public static native void closeConfig(long h);
public static native String getString(long h, String key);            // null absent
public static native String getStringOrDefault(long h, String key, String def);
public static native int getIntOrDefault(long h, String key, int def);
public static native boolean getBooleanOrDefault(long h, String key, boolean def);
public static native String[] getPropertyRaw(long h, String key);     // {typeTag,text} | null ; tag: STRING|INT|LONG|BOOL|DOUBLE|LIST…
public static native String[] getCollectionRaw(long h, String key);   // null absent; raw string values
public static native void setPropertyText(long h, String key, String value);        // autosave
public static native void addPropertyText(long h, String key, String[] values);     // autosave
public static native void removeProperty(long h, String key);                       // autosave
public static native void resetConfig(long h);                                      // clear + save
public static native void saveConfig(long h);
public static native boolean hasProperty(long h, String key);
```
Java façade converts `Object` values: enum→`name()` handled in `ConfigProxyHandler.handleSetter` (`:106-124`); others `String.valueOf` except collections → `addPropertyText`. `getProperty(Class)` conversion (BeanUtils) stays Java from raw text/tag. `ensure(map)` stays Java loop (`ConfigManager.java:334-345`).

**Semantics to replicate (Commons Configuration2 2.8.0 `PropertiesConfiguration`, builder defaults via `ConfigManager.java:42-58`):**
- Constructor: file = `VitaLiteDir/config`; if missing → `mkdirs(parent)` + create empty file (IOException swallowed), then builder over file, `setAutoSave(true)` — **every** mutating op (`setProperty/addProperty/clearProperty` via remove, `reset`) synchronously rewrites file; save failure surfaces as `ConfigurationException` sneaky-thrown (`@SneakyThrows` on set/save/remove). Lazy load: file parsed on first configuration access; parse failure → `ConfigurationException` on that access, getters that catch `ConfigurationException` (`getProperty(Class)`, `getStringOrDefault`, `getIntOrDefault`, `getBoolean*`, `getCollection`) return default/null and log via `Logger.error` where coded — mirror per-method catch table in `ConfigManager.java:137-345` (note `getString` logs, `getInt` delegates to logging variant, `hasProperty` wraps in `RuntimeException`).
- Format: extended Java properties. Parse: `=`/`:`/whitespace separators, `\\` line continuation, `\uXXXX` escapes, `#`/`!` comments, keys may contain escaped separators/spaces. Default list delimiter `,` — unescaped comma splits values into lists on read (`getString` re-joins with `,`; `getCollection` returns elements). Duplicate keys in file: later wins as list replacement per layout semantics (seam-pinned).
- Write (byte-exact target): layout preserves entry order (existing keys keep position, new keys appended), preserves comment/blank lines attached in file, escapes in keys and values: backslash, newline→`\n`, tab→`\t`, CR→`\r`, FF→`\f`, leading space in value, `#`/`!` at value start, `=`/`:` in **keys**; writes `key=value` per line (multi-value entries as repeated `key=value` lines in 2.8.0 layout — seam-pinned); non-ASCII written as `\uXXXX` (default `escapeUnicode=true` in the writer used by `FileBasedConfigurationBuilder` save — seam-pinned with a unicode case); line separator `\n`; no header comment (none configured anywhere in `ConfigManager`).
- Typed reads (Commons converters): `getInt` parses trimmed decimal (also accepts `0x`? BeanUtils/misc converters… seam-pinned cases: `0x10`, `010`, ` 42 `, `4.0`→error→default), `getBoolean` accepts `true/false/yes/no/on/off/1/0` case-insensitive (else error→default/false). ConfigProxyHandler layer (`ConfigProxyHandler.java:36-99`): getters by prefix `get|is|should`, key from `@ConfigKey.value` else decapitalized method suffix; defaults: empty defaultValue → manager zero-values (`getBoolean`=false, `getInt`=0, `getString`=null, enum→null); non-empty → `getXOrDefault`; enum parse failure → enum of defaultValue, else null; long/double/float return 0-value when null; setters: null → store `""`, enum → `name()`, else value as-is.
- `ClientConfig` (`util/ClientConfig.java`, `@ConfigGroup("VitaLiteOptions")`): all keys/defaults stay Java annotations; proxy is generic.

**Seam:** `ConfigStoreSeam` (module `base-api`): `String scenario(String fileContent, String opsJson)` → JSON `{results:[…],finalFile:String,exceptionClass,exceptionMessage}` executing ops through real `ConfigManager` on a temp file. Real inputs: copies of `~/.runelite/vitalite/{CachedUUID,CachedRandomDat,CachedBanks,BreakHandler,VitaLiteOptions}` when present (recording machine currently has empty `VitaLiteOptions`), plus synthetic contents: comments/blank lines/duplicates/commas-in-values/escaped separators/unicode/backslash paths/Windows paths as values/Base64 with `=` padding/username keys with spaces and `@`. This seam pins the byte-exact writer; gate compares `finalFile` byte-for-byte.

**Stays Java:** `ConfigFactory`, `ConfigProxyHandler`, `VitaConfig`, `ClientConfig` and all config interfaces (reflection proxies), `ConfigManager` façade shell.

---

## Unit: `hub` — JVM-DATA/PRE-JVM-capable

**Sources:** `api/.../services/hub/{HubFetcher,HubSignature,HubState,HubRepo,HubManifest,HubPlugin,HubVersions,HubService,HubLoader}.java`; callers: `api/.../ui/sdn/{VitaExternalsPanel,ReposPage,HubIcons}.java` (Swing, worker threads), `HubLoader.load(PluginManager)` at client start.

**Bridge (`NativeHub`)** — Java `HubService`/`HubLoader`/`HubIcons` orchestration (single-thread executor, listeners, `PluginReloader` calls) stays Java; Rust owns fetch/verify/state-file/download/version:
```java
public static native long openHub(String hubDir);                       // reads+normalizes state.json (once)
public static native String loadStateJson(long h);                      // normalized pretty JSON (Java hydrates HubState fields once)
public static native void saveStateJson(long h, String prettyJson);     // atomic write (see below)
public static native String fetchManifest(long h, String url, boolean official);
   // {"manifest":<json>|null,"error":<str>|null,"cached":bool,"newHighestSequence":long|-1}
public static native String[] downloadVerified(String url, String destPartPath, String expectedSha256, long expectedSize);
   // {"", ""} ok | {"", errorMessage} ; deletes part on mismatch (Java builds display message)
public static native String sha256File(String path);                    // throws IOException
public static native int compareVersions(String a, String b);
public static native boolean runsOnVersion(String minimumOrNull, String runningOrNull);
public static native String resolveRepoUrl(String input);               // throws IllegalArgumentException exact msg
public static native String repoLabel(String url);
public static native boolean verifySignature(byte[] data, String base64Sig, String base64PubKeyX509);
public static native void closeHub(long h);
```
Java `HubState` object remains in-memory mirror: hydrated once from `loadStateJson`; mutations (repos/installed/sequences/pendingDeletes/thirdPartyWarned) are Java-side, flushed via `saveStateJson` at the same points `HubState.save()` is called today, always under `synchronized(state)`. Rust sequence copy is authoritative only through the `{url→seq}` it returns from `fetchManifest` (Java `HubFetcher` updates `state.sequences` + calls `saveStateJson` on `newHighestSequence>0` — mirroring `HubFetcher.java:110-121`).

**Mirror exactly:**
- Dirs: `hub/`, `hub/plugins/`, `hub/cache/`, `hub/cache/icons/`, `hub/download/` (`HubState.java:33-36`, `HubFetcher.java:26`, `HubService.java:424`).
- `state.json`: Gson pretty (2-space, `disableHtmlEscaping`), field order `repos,installed,sequences,pendingDeletes,thirdPartyWarned` (`HubState.java:54-57`); `HubRepo`: `url,official,enabled`; `Installed`: `id,repo,version,sha256,file,requires`. Read: missing/corrupt → new empty state + stderr `Vita Hub: could not read {file}: {msg}` (Logger.error). Gson instantiates `HubRepo` via Unsafe (no no-arg ctor) — missing `enabled` → **false** (field initializer bypassed); missing fields in `Installed` → nulls. Normalize (`HubState.java:76-98`): null collections→empty; drop repos with null url or (`official && url!=OFFICIAL_URL`); ensure exactly one official (by URL) moved to index 0 and forced `official=true` (created with `enabled=true` via ctor if absent). Save (`:102-113`): write `state.json.tmp`, `ATOMIC_MOVE|REPLACE_EXISTING` **only** (no fallback — unsupported → IOException caught, error logged, tmp left behind).
- Fetch (`HubFetcher.java:55-84`): download manifest bytes; if official also download `{url}.sig` (ASCII string; non-ASCII bytes → replacement chars per US_ASCII decode, then re-encoded on cache-write) and verify; `check()`; cache bytes (+sig) to `cache/{sha256(url)[:16]}.json/.sig`. Any `IOException|InterruptedException|IllegalStateException` → failure string; then try cache: if `.json` regular file, read sig if regular else null, `check(fresh=false)`; success → error=`{failure} (showing the last good copy)`, cached=true. `describe()`: msg starts `HTTP 404`→`no plugins.json there (HTTP 404)`; starts `HTTP `→`the server answered {msg}`; else `couldn't connect{: ({msg})}`.
- `check()` (`:103-126`): official && !verify → `IllegalStateException("the official manifest's signature is not valid; it was not used")`. Gson parse (lenient? `new Gson()` default strict-ish — seam-pinned) failure → `IllegalStateException("plugins.json is not valid: {msg}")`. `manifest==null || plugins==null` → `IllegalStateException("plugins.json lists no plugins")` (**trap:** implicit no-arg ctor initializes `plugins=[]`, so missing key passes with empty list; explicit `"plugins":null` fails). Filter: drop plugin if any of `id,url,sha256,version` null or `id`/`version` not full-match `[A-Za-z0-9._-]+`. Anti-rollback (official only): `seq < newest` → `IllegalStateException("the official manifest is older than one already seen; it was not used")` (both fresh and cached paths); `fresh && seq>newest` → record+save state immediately (before cache write).
- Signature (`HubSignature.java:14-47`): ECDSA P-256, `SHA256withECDSA` over exact manifest bytes, sig = Base64 DER (trimmed), pubkey X.509 Base64 constant `MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEO+tpWhwrHfctiC3QAiqCIVgL4ANbHG8mP5kdxDRWO2CtkisrOKUy8O0Slud1rgE6idbs0PfK0WLb7MQOKG4ffQ==`; any exception/null → false.
- HTTP: connect 15s, request 60s, redirects NORMAL, headers `User-Agent: VitaLite-Hub`, `Cache-Control: no-cache`; non-200 → `IOException("HTTP {code}")`. `file:` URLs: read/copy via `Paths.get(URI.create(url))` (Windows URI quirks preserved by Rust `url` file parsing — seam case).
- Jar download verify (`HubService.java:419-433`): `runs(minVita)` gate first (`IllegalStateException("{display} needs VitaLite {min} or newer")`); temp `hub/download/{id}.part`; condition `(size>0 && size!=actual) || !sha.equalsIgnoreCase(expected)` (sha computed regardless) → delete part, `IllegalStateException("{display} did not match its published hash; nothing was installed")`. Place: move to `hub/plugins/{id}-{version}.jar`, record Installed (`file` = absolute path), save state, `load()`. Icon flow (`HubIcons.java:91-99`): ≤512KiB else reject, sha check skipped when null/empty.
- Versions (`HubVersions.java:26-68`): parts = trim split `[._-]`; number = leading-digit prefix (`\D.*$` stripped), empty→0, `Long.parseLong` overflow → `NumberFormatException` propagates; missing indexes → 0; `Long.compare` per part. `runs`: min null/empty or running null → true; else `compare(running,min)>=0`. Running version read stays Java (manifest resource via classloader, `HubVersions.java:50-64`) and passed in.
- `resolve` (`HubRepo.java:26-40`): trim; `owner/repo` regex → `https://raw.githubusercontent.com/{t}/HEAD/plugins.json`; `https://github.com/{owner}/{repo}[/]*` → recurse; `https://` or `file:` → keep if ends `.json` else strip trailing `/`s + `/plugins.json`; else `IllegalArgumentException("Enter owner/repo or an https address of a plugins.json")`. `label()`: raw.githubusercontent → first two path segments, else url.

**Seam:** `HubSeam` (module `api`): `String manifestScenario(String url, boolean official, String stateJson)` (temp `-Duser.home`, `file:` URLs to fixture manifest/sig/state) → JSON `{manifest,error,cached,newHighestSequence,stateAfter,cacheFiles:{name:sha256}}`; `String verifyScenario(String dataB64,String sigB64,String pubB64)` via generated EC keypair (official-constant path cannot be positively tested without maintainer key — seam records tamper-rejection cases only; positive verify covered with generated key through `HubSignature.verify`); `String[] versionsScenario(String a,String b,String min,String running)`; `String downloadScenario(String url,String expectedSha,long size)` with local server + `file:` cases. Edge: seq equal/less/greater (official tampered-sig still rejects before seq — note limitation), cached-fallback success/failure, missing cache sig, filter regex cases, version `1.0-alpha`/`1..2`/empty/overflow digits.

**Stays Java:** `HubService` (executor, listeners, plan/dependents DFS order, update/uninstall sequencing, `PluginReloader` calls), `HubLoader` (topo load + pending-delete sweep), `HubIcons` (Swing cache), `HubManifest/HubPlugin/HubRepo` data classes (binary compat for UI), `HubState` façade object.

---

# Scope C — Profiler cores

## Unit: `stack-analyzer` — PURE

**Sources:** `base-api/.../profiler/recording/{StackAnalyzer,MethodStats,CallTreeNode,MethodTimingResults}.java`, `visualization/FlameGraphNode.java` (aggregation half). Sole producer: `JFRMethodRecorder.analyze()` (`recording/JFRMethodRecorder.java:125-180`, stays Java — JFR `RecordingFile` decode); consumers: recording views + `ProfilerServer` (via rebuilt Java objects).

**Bridge:** one batched native call per recording (Java loop decodes JFR → flattened arrays; no per-event crossings):
```java
// NativeProfiler
public static native long analyzePrepare(int filterMode, String filter); // 0 ALL 1 PACKAGE 2 CLASS
public static native String analyzeAll(long h, int[] kinds, boolean[] truncated,
    int[] frameStarts, int[] frameCounts, String[] frameClasses, String[] frameMethods,
    String[] allocClasses, long[] allocBytes, String[] lockThreads, String[] lockClasses, long[] lockNanos,
    int samplePeriodMs, long startMs, long endMs, boolean allocRecorded, boolean locksRecorded);
public static native void analyzeClose(long h);
```
Kinds: `0=CPU,1=NATIVE,2=ALLOC,3=LOCKWAIT`; per-event arrays parallel to `kinds` (unused slots `""`/`0`). Return: one JSON string (per-recording, not per-frame) encoding `MethodTimingResults`:
```json
{"totalSamples":0,"truncatedSamples":0,"nativeSamples":0,"samplePeriodMs":0,"start":0,"end":0,
 "methods":[{"key":"","self":0,"total":0}],
 "nativeMethods":[{"key":"","self":0,"total":0}],
 "flame":{node}, "callTree":{node}, "callersTree":{node},
 "methodNodes":[{"key":"","className":"","methodName":"","packageName":"","self":0,"total":0,
                 "callers":[[key,count]…],"callees":[[key,count]…]}],
 "allocations":null|{"totalBytes":0,"byClass":[[k,bytes,events]…],"bySite":[[k,bytes,events]…]},
 "lockWaits":null|{"waits":[[key,totalNanos,count,maxNanos]…]}}
```
`{node}` = `{"method":"","className":"","package":"","samples|total":0,"self":0,"children":[…]}` flame uses `samples`, trees use `total`+`self`. Children in **insertion order**. Java façade rebuilds `FlameGraphNode`/`CallTreeNode`/`MethodStats`/`MethodTimingResults` (constructors set parent links; `FlameGraphNode.bounds` stays default `new Rectangle()`). Rust port:
```rust
pub fn analyze(filter: Filter, events: &[Event]) -> Results;
```
**Mirror exactly** (`StackAnalyzer.java:74-180`):
- Include predicate = `JFRMethodRecorder.matchesFilter` (`JFRMethodRecorder.java:199-209`): ALL→true; PACKAGE→`filter.isEmpty() || class.startsWith(filter)`; CLASS→`filter.isEmpty() || class.equals(filter)`.
- CPU: `samples++` always; `truncatedSamples++` if flag. `shown` = frames passing include, original order. Per shown frame: `stats[key]` created (`MethodStats(key)` derives class/method by **lastDot>0** split — `MethodStats.java:20-29`; differs from frame fields when class empty: key `.foo` → class `""`, method `.foo`); `methodNodes[key]` created from frame fields + `packageName` (lastDot>0 else `""`, `StackAnalyzer.java:52-55`). Self++ only if **original index 0**; total++ once per key per sample (dedup set). Caller/callee pairs: adjacent **original** frames i,i+1 both included, dedup per sample by `callerKey\0calleeKey`, increment both maps. If `shown` empty → stop (no tree/flame counts). `topShown = (shown[0] is frames[0])` ≡ original index 0 included. Flame root `addSample`, callTree root total++; walk shown reversed for flame (child key = `className+'.'+methodName`, `FlameGraphNode.java:57-64`) + callTree (child key = frame key), addSelf only when shown-index 0 && topShown; walk shown forward for callersTree same rule.
- Native: `nativeSamples++`; index 0 always counted even if filtered out; indices >0 filtered; self at 0; total deduped per key; **no** tree/node/pair updates.
- Alloc: `allocatedBytes += bytes` (wrapping i64); byClass[objectClass] += (bytes,count); site = first included frame's key else `(outside the filter)`.
- LockWait: `where` = first **6** frames (unfiltered) keys joined `" < "`; key = `thread\0lock\0where`; totals `[sumNanos,count,max]`.
- Results gate: allocations/locks objects present iff recorded flags true (data collected regardless is dropped) (`StackAnalyzer.java:170-175`); `recordingDurationMs = end-start` (wrapping sub).
- `CallTreeNode` children/callers/callees are `HashMap` in Java — `getChildren()` order is hash order; sorted getters (`CallTreeNode.java:83-110`) stable-sort by count desc over that order → **tie order differs** from Rust insertion order. Accepted deviation, documented: gate comparator canonicalizes equal-count groups; counts/sets must match exactly. Same for `MethodTimingResults.sorted` (`MethodTimingResults.java:170-174`) over `HashMap` values.

**Seam:** `StackAnalyzerSeam` (module `base-api`): `String scenario(String scenarioJson)` builds `Frame` lists, drives real analyzer, serializes results with the **same JSON shape** as the native return (seam-side serializer) → gate compares Rust JSON canonically (trees compared as ordered-by-insertion after normalizing tie-groups in sorted views; raw child order compared as sets per parent). Cases: recursion (same key repeated adjacent + non-adjacent), top-filtered CPU (no self anywhere), all-filtered, empty frames, truncated, native with filtered head, alloc outside filter, lockwait >6 frames, duplicate adjacent pairs, class with leading dot, `$Lambda` class names (flame display only — Java side).

## Unit: `heap-diff` — PURE

**Sources:** `heap/{HeapDiff,HeapSnapshot}.java`; caller `heap/HeapTab.java:186` (`between`), capture `HeapSnapshot.capture()` stays Java (`DiagnosticCommands` MXBean invoke, `DiagnosticCommands.java:25-33`).

**Bridge (`NativeProfiler`):**
```java
public static native String heapParse(String histogramText, long timeMs); // JSON snapshot
public static native String heapDiff(String beforeJsonOrNull, String afterJson); // JSON rows
public static native String readableClassName(String jvmName);
```
Rust array-oriented internal core (`pub fn heap_diff(before:&[ClassCount], after:&[ClassCount])->Vec<Row>`) operated by the JSON wrappers above (per-snapshot calls, not per-row).
**Mirror:** totals keyed `name\0module` in `LinkedHashMap` insertion order; iterate after-totals first (consume/mark before), then leftovers; row order = after-map insertion then gone insertion; sort `byteDelta` **descending** then `name` ascending (`HeapDiff.java:64` — stable sort; name ties across modules keep insertion order). Sums wrap i64. `parse` (`HeapSnapshot.java:76-95`): split `\\R` (Java line terminators `\n,\r,\r\n,\u2028,\u2029,\u0085`), row regex `^\s*\d+:\s+(\d+)\s+(\d+)\s+(\S+)(?:\s+\((.*)\))?\s*$`, total regex `^\s*Total\s+(\d+)\s+(\d+)\s*$`; totals = Total line if present else summed rows; `Long.parseLong` overflow throws (propagates). `readable` (`:103-122`): leading `[` count = dims; element map Z/B/C/S/I/J/F/D → primitive names; `L…;` → strip; else verbatim; + `[]`×dims.
Sort trap: Java `String.compareTo` is UTF-16 code-unit order; Rust `str` cmp is byte order — equal for BMP/ASCII class+module names (all realistic), differs only for astral chars in module names. Note, accept.

**Seam:** `HeapSeam`: `String parseScenario(String text,long time)`, `String diffScenario(String beforeJsonOrNull,String afterJson)` → same JSON shapes. Real input: one live `HeapSnapshot.capture()` text recorded in bridge JVM (full GC in recording JVM acceptable), plus synthetic: duplicate name+module rows (different loaders), gone classes, tie byteDeltas, array class names (`[B`, `[[Ljava.lang.Object;`), missing Total line.

## Unit: `gc-pause-stats` — PURE

**Sources:** `gc/{GCPauseAnalyzer,GCPauseEvent}.java`; caller `resource/ResourceMonitorTab.java:42,220` (`new GCPauseAnalyzer(500)`, `getStatistics()`).

**Bridge:** `public static native long[] gcStatistics(long[] durationsMs); // {count,total,avg,p95,p99,longestIndex}` — called from kept Java `GCPauseAnalyzer.getStatistics()` with durations extracted from its deque. Ring buffer, MXBean listener, heap-pool sums stay Java.
**Mirror** (`GCPauseAnalyzer.java:98-130`): empty → `{0,0,0,0,0,-1}`; total = wrapping sum; avg = `total/count` truncating; sort copy ascending; percentile(f): `idx=(int)ceil(f*len)-1` clamped [0,len-1] (f=0.95/0.99, double math — replicate with f64 `ceil`); longest = first index achieving max (strict `>` scan). `GCPauseEvent.determineGCType` (`GCPauseEvent.java:26-38`) pure substring logic stays Java (used by UI labels; trivial).

**Seam:** `GcStatsSeam`: `String statsScenario(String durationsJson)` → `{count,total,avg,p95,p99,longestIndex}`; cases empty, single, ties for max, unsorted, i64-overflow sum, percentile boundaries len=1/20/100.

## Unit: `profiler-json` — PURE rendering

**Sources:** `server/ProfilerServer.java` JSON handlers (`:140-627`). Transport (`com.sun.net.httpserver.HttpServer`, executor, routing, method gating) stays Java; only pure rendering of already-collected rows moves.

**Bridge (`NativeProfiler`)** — one call per HTTP request:
```java
public static native String renderMethodsJson(String[] keys, String[] classes, String[] methods,
    int[] self, int[] total, int totalSamples, int periodMs, boolean nativeMode);
public static native String renderAllocRowsJson(String[] names, long[] bytesArr, long[] eventsArr, long totalBytes, int top);
public static native String renderLockRowsJson(String[] keys, long[][] totals, int top, String threadFilter);
public static native String renderExactJson(String[] labels, long[] calls, double[] totalMs, double[] avgMs, double[] minMs, double[] maxMs, long timestampMs, boolean enabled);
```
Java handlers build maps in existing key order and Gson-serialize — **decision:** native returns the complete endpoint body JSON string (handlers delegate wholesale for `handleJfr` method rows, `handleHotspots`, `handleNative`, `handleAllocations`, `handleLocks`, `handleExact`); `handleRoot` help text, `handleStatus/Resources/Threads/Gc/Frames/Histogram` stay Java (JVM-collected data).
**Mirror:** `round(v,p)=Math.round(v*10^p)/10^p` Java semantics (floor(x+0.5) for positives, NaN→0, overflow→Long.MAX_VALUE — implement, don't use Rust `round`); `percent(part,total)= total==0?0:part*100.0/total` f64; confidence thresholds ≥100 HIGH, ≥30 MEDIUM, ≥10 LOW else VERY_LOW (`ProfilerServer.java:200-223,590-620`); sort orders: methods pre-sorted Java-side by self desc (stable over rebuilt insertion order — tie trap as §stack-analyzer), alloc rows by bytes desc stable, lock rows: iterate sorted-by-total[0] desc, skip non-matching `thread.contains(filter)`, stop after `top` emitted (`:456-475`); lock key split = Java `split("\0",3)` semantics (limit 3, trailing empties kept) implemented in Rust. Gson output: `disableHtmlEscaping + serializeNulls` (`ProfilerServer.java:42`), key order = construction order per handler (specified in seam JSON), doubles formatted as Java `Double.toString` (e.g. `1.0E7`, `12.3`) — Rust must emulate Java double formatting, serde_json default differs (trap). Estimated ms = `(long)self*period` (i64 wrap).

**Seam:** `ProfilerJsonSeam`: `String renderScenario(String kind, String rowsJson)` invoking original private statics via reflection (`methods`, `allocationRows`, plus handler-level map building replicated by seam calling the private helpers) → JSON string compared byte-for-byte (after canonical key-order normalization by handler). Cases: zero totals, top=0/negative (Java `limit` clamps ≥0), lock thread filter, huge doubles for round/format, unicode/`</script>` in names (html-escaping off).

## Stays Java (Scope C) — complete list

- `JFRMethodRecorder`, `FullRecording`, `monitoring/FrameEvent` — `jdk.jfr` Recording/RecordingFile/events.
- `FrameProfiler`, `StackSampler` — JFR `vita.Frame` events + `ThreadMXBean.getThreadAllocatedBytes` + GC MXBeans; snapshot percentile code intertwined, stays.
- `MethodProfiler` — bytecode instrumentation timings (data source for exact/CSV; CSV stays Java).
- `ResourceMetricsCollector`, `MetricSnapshot` (holder), `CircularBuffer<T>` (generic store) — `ManagementFactory` MXBeans.
- `GCPauseAnalyzer` listener/buffer/heap sums, `GCPauseEvent` — JMX `NotificationEmitter` + `GcInfo` maps.
- `HeapSnapshot.capture`, `DiagnosticCommands` — platform MBeanServer diagnostic commands.
- `AdvancedVMAccess`, `ModuleBootstrap`, `VM`, `jvm/ClassLayout`, `jvm/VmFlags`, `jit/{CodeCache,CodeList,Directives}`, `jvm/JvmTab`, `jit/JitTab`, `threads/ThreadsTab` — `jdk.internal.misc.Unsafe/VM`, trusted lookup, `HotSpotDiagnosticMXBean`, CompilationMXBean.
- `ProfilerServer` transport + JVM-backed handlers (`status/resources/threads/gc/frames/histogram/jfr-start/stop/full/exact-enable…`) — `HttpServer`.
- All Swing surfaces: `ProfilerWindow`, `ProfilerTheme`, `ProfilerTab`, `visualization/FlameGraphPanel` (layout/`Rectangle` bounds), `recording/{RecordingTab,RecordingViews,ResultsView,MethodsView,NativeView,AllocationsView,CallTreeView,FlameView,ExactTimingView,MethodDetailsView}`, `heap/HeapTab` (table/export), `resource/ResourceMonitorTab`, `threads/ThreadsTab`, `jvm/JvmTab`, `jit/JitTab`.
- `FlameGraphNode`/`CallTreeNode`/`MethodStats`/`MethodTimingResults` Java classes remain as the rebuilt data model (binary compat with views/server); only their aggregation math moves.

---

### Critical Files for Implementation

- `src/main/java/com/tonic/vitalite/Main.java` — ordered startup sequence, `loadArtifacts` filtering/exit-0, dev-vs-prod branch that defines the Rust/Java split points (`begin`/`launch`).
- `src/main/java/com/tonic/classloader/RLClassLoader.java` — `Libs` consumption contract (gamepack-first lookup, signed-jar bypass, `release` on define) that the bulk-transfer API must satisfy.
- `plugins/src/main/java/com/tonic/plugins/profiles/session/ProfilesSession.java` — v2 format, AES/CBC+IV layout, v1 migration, save/backup/atomic-move semantics for `profiles-store`.
- `api/src/main/java/com/tonic/services/hub/HubFetcher.java` — signature/anti-rollback/cache-fallback ordering that `hub` must reproduce exactly, incl. the `check()`-before-cache sequence.
- `base-api/src/main/java/com/tonic/services/profiler/recording/StackAnalyzer.java` — counting rules (self/topShown/pairs/native-index-0) that the batched `stack-analyzer` port must match bug-for-bug.