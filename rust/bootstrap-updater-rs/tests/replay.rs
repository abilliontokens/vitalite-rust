//! Replays the recording through the port alone: the crate's proof once the gate no longer runs.
#[path = "../../tools/replay/cases.rs"]
mod cases;

#[test]
fn replay_recorded_cases() {
    cases::replay(env!("CARGO_MANIFEST_DIR"), bootstrap_updater_rs::call_json);
}
