# Glossary — VitaLite → Rust Port

- **`VITA_DIR`**: `<user home>/.runelite/vitalite` (`%USERPROFILE%\.runelite\vitalite` on Windows, `$HOME/.runelite/vitalite` on Unix). Holds the provisioned JDK (`jdk/`), `repository2/`, `logs/`, and `pathfinder/`.
- **Hosted mode (`-Dvitalite.hosted=true`)**: Execution started by the `vitalite[.exe]` Rust host embedding HotSpot in a single process, with native methods bound via `RegisterNatives` before Java entry runs.
- **Direct mode (`-safeLaunch`)**: When `app` argv contains the exact token `-safeLaunch` (as opposed to `--safeLaunch`). Skips version gating and default child JVM flags.
- **Seam (`com.tonic.seams.<Name>Seam`)**: A static Java harness class in a module's main source set conforming to `ADR-018`, bridged by `rust-anything` to record deterministic input/output cases against the original Java implementation. Excluded from shipped jars.
- **L1 (Gate)**: `rust-anything record`, `diff`, and `gate` proving `port.rs` matches the Java original on `cases.jsonl` while satisfying lint, panic, unsafe, literal, API, coverage, and size checks.
- **L2 (Façade replay)**: `rust/tools/facade-replay/FacadeReplay.java` replaying `cases.jsonl` against the wired Java façade and typed JNI binding (`vitalite-jni`), verified with control (`java`) and `native` runs. From Phase 8 step 2 every unit with a live façade also has it as a JUnit test (`<module>/src/test/java/com/tonic/seams/<Unit>ReplayTest.java`), skipped unless the test JVM is given `-Dvitalite.native.lib=<library>`.
- **L3 (Corpus / Shadow parity)**: Verification on real VitaLite/OSRS data (real jars, patches, collision/object/sea maps, graphs) or 10k–100k generated scenarios run through both Java and Rust in one JVM.
- **Kill switch (`ADR-016`)**: `-Dvitalite.unit.<unit-id>=java` forces a wired unit back onto its Java original via `NativeBridge.use("<unit-id>")`; `VITALITE_STARTUP=java` bypasses Phase 1 Rust startup orchestration.
- **GWEB v2**: Non-serialized binary replacement for `graph.dat` replacing Java `ObjectInputStream`.
- **`trajectories.vt2`**: Rust-owned binary format replacing `data/trajectories.dat` via one-time migration.
