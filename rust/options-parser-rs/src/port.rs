//! The Rust port of `base-api/src/main/java/com/tonic/seams/OptionsParserSeam.java`
//! (covering `OptionsParser.java` and `VitaLiteOptions.java`).
//!
//! `parse_options` is the typed production entry point. `parse` is the seam export: it decodes
//! the argv from JSON, calls `parse_options` and writes the result the way `OptionsParserSeam`
//! does (`SeamJson.escapeString` escaping, key order, line splitting).

#![forbid(unsafe_code)]

use std::fmt::Write as _;

/// The fields of `VitaLiteOptions`, with the Java defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VitaLiteOptionsState {
    pub rsdump: Option<String>,
    pub no_plugins: bool,
    pub incognito: bool,
    pub safe_launch: bool,
    pub min: bool,
    pub no_music: bool,
    pub proxy: Option<String>,
    /// `--launcherCom`, kept as text like the Java field.
    pub port: Option<String>,
    pub disable_mouse_hook: bool,
    pub legacy_login: Option<String>,
    pub jagex_login: Option<String>,
    pub run_injector: bool,
    pub target_bootstrap: Option<String>,
    pub world: i32,
    pub auto_enter_game: bool,
}

impl Default for VitaLiteOptionsState {
    fn default() -> Self {
        Self {
            rsdump: None,
            no_plugins: false,
            incognito: false,
            safe_launch: false,
            min: false,
            no_music: false,
            proxy: None,
            port: None,
            disable_mouse_hook: false,
            legacy_login: None,
            jagex_login: None,
            run_injector: false,
            target_bootstrap: None,
            world: -1,
            auto_enter_game: true,
        }
    }
}

/// How `OptionsParser.parse` ended: it returned, or it asked the process to exit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseOutcome {
    /// Returned normally with the arguments that are not VitaLite options.
    Ok { passthru: Vec<String> },
    /// `-help` or `--help`: the help text is in `stdout`, the exit code is 0.
    Help,
    /// An int option got a value `Integer.valueOf` rejects: the message is in `stderr`, the exit
    /// code is 1.
    BadInt { option: String, value: String },
}

/// The state after parsing, the outcome, the lines printed and the exit code requested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseResult {
    pub state: VitaLiteOptionsState,
    pub outcome: ParseOutcome,
    /// One element per `System.out.println` call (an element may itself contain line breaks).
    pub stdout: Vec<String>,
    /// One element per `System.err.println` call.
    pub stderr: Vec<String>,
    /// `Some(code)` when Java would have called `System.exit(code)`.
    pub exit_code: Option<i32>,
}

// The lines `OptionsParser.help()` prints (`OptionsParser.java:118-131`): the usage line, the
// `@CLIArgument` descriptions of `VitaLiteOptions` in field order (fields with a blank
// description are not listed), then the `-J` line.
const HELP: [&str; 15] = [
    "Usage: vitalite [options]",
    "Options:",
    "  --rsdump: [Optional] Path to dump the gamepack to",
    "  -noPlugins: [Optional] Disables loading of core plugins",
    "  -min: Run with minimum memory on jvm (auto enables also -noPlugins and -noMusic)",
    "  -noMusic: Prevent the loading of music tracks",
    "  --proxy: Set a proxy server to use (e.g., ip:port or ip:port:username:password)",
    "  -disableMouseHook: Disable RuneLites mousehook DLL from being loaded or called",
    "  --legacyLogin: details for logging int (user:pass)",
    "  --jagexLogin: details for logging int (sessionID:characterID:displayName) or path to runelite credentials file",
    "  -runInjector: For use with developing mixins to runt he injector on launch",
    "  --targetBootstrap: Bootstrap a specific runelite version",
    "  --world: Set the world",
    "  -autoEnterGame: Whether we enter the game (world) automatically or not. Login happens automatically regardless.",
    "  -J<option>: Pass <option> to the Java virtual machine",
];

/// The lines `OptionsParser.help()` prints, in order.
pub fn help_lines() -> Vec<&'static str> {
    HELP.to_vec()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Flag,
    Int,
}

/// The `@CLIArgument` fields of `VitaLiteOptions`.
#[derive(Clone, Copy)]
enum Opt {
    Rsdump,
    NoPlugins,
    Incognito,
    SafeLaunch,
    Min,
    NoMusic,
    Proxy,
    LauncherCom,
    DisableMouseHook,
    LegacyLogin,
    JagexLogin,
    RunInjector,
    TargetBootstrap,
    World,
    AutoEnterGame,
}

impl Opt {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "rsdump" => Self::Rsdump,
            "noPlugins" => Self::NoPlugins,
            "incognito" => Self::Incognito,
            "safeLaunch" => Self::SafeLaunch,
            "min" => Self::Min,
            "noMusic" => Self::NoMusic,
            "proxy" => Self::Proxy,
            "launcherCom" => Self::LauncherCom,
            "disableMouseHook" => Self::DisableMouseHook,
            "legacyLogin" => Self::LegacyLogin,
            "jagexLogin" => Self::JagexLogin,
            "runInjector" => Self::RunInjector,
            "targetBootstrap" => Self::TargetBootstrap,
            "world" => Self::World,
            "autoEnterGame" => Self::AutoEnterGame,
            _ => return None,
        })
    }

    fn kind(self) -> Kind {
        match self {
            Self::Rsdump
            | Self::Proxy
            | Self::LauncherCom
            | Self::LegacyLogin
            | Self::JagexLogin
            | Self::TargetBootstrap => Kind::Text,
            Self::World => Kind::Int,
            Self::NoPlugins
            | Self::Incognito
            | Self::SafeLaunch
            | Self::Min
            | Self::NoMusic
            | Self::DisableMouseHook
            | Self::RunInjector
            | Self::AutoEnterGame => Kind::Flag,
        }
    }
}

impl VitaLiteOptionsState {
    fn set_text(&mut self, opt: Opt, value: &str) {
        let value = Some(value.to_owned());
        match opt {
            Opt::Rsdump => self.rsdump = value,
            Opt::Proxy => self.proxy = value,
            Opt::LauncherCom => self.port = value,
            Opt::LegacyLogin => self.legacy_login = value,
            Opt::JagexLogin => self.jagex_login = value,
            Opt::TargetBootstrap => self.target_bootstrap = value,
            _ => {}
        }
    }

    fn set_flag(&mut self, opt: Opt, on: bool) {
        match opt {
            Opt::NoPlugins => self.no_plugins = on,
            Opt::Incognito => self.incognito = on,
            Opt::SafeLaunch => self.safe_launch = on,
            Opt::Min => self.min = on,
            Opt::NoMusic => self.no_music = on,
            Opt::DisableMouseHook => self.disable_mouse_hook = on,
            Opt::RunInjector => self.run_injector = on,
            Opt::AutoEnterGame => self.auto_enter_game = on,
            _ => {}
        }
    }
}

/// Port of `OptionsParser.parse` on a `VitaLiteOptions`: what it sets, prints and asks the
/// process to do.
pub fn parse_options(args: &[String]) -> ParseResult {
    let mut state = VitaLiteOptionsState::default();
    let mut passthru: Vec<String> = Vec::new();
    let mut stderr: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "-help" || arg == "--help" {
            return ParseResult {
                state,
                outcome: ParseOutcome::Help,
                stdout: HELP.iter().map(|line| (*line).to_owned()).collect(),
                stderr,
                exit_code: Some(0),
            };
        }
        let Some(rest) = arg.strip_prefix('-') else {
            i += 1;
            continue;
        };
        let name_part = rest.strip_prefix('-').unwrap_or(rest);
        let (name, value) = match name_part.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (name_part, None),
        };
        // The next argument is this option's value when it does not look like an option.
        let candidate = if value.is_none() {
            args.get(i + 1)
                .map(String::as_str)
                .filter(|next| !next.starts_with('-'))
        } else {
            None
        };

        let Some(opt) = Opt::from_name(name) else {
            passthru.push(arg.to_owned());
            if let Some(next) = candidate {
                passthru.push(next.to_owned());
            }
            i += 1 + usize::from(candidate.is_some());
            continue;
        };

        let consumed = match opt.kind() {
            Kind::Flag => {
                // Only a literal true/false word is taken as the flag's value.
                let word = candidate.filter(|next| is_bool_word(next));
                let text = value.or(word).unwrap_or("true");
                state.set_flag(opt, text.eq_ignore_ascii_case("true"));
                word
            }
            Kind::Text | Kind::Int => {
                let Some(text) = value.or(candidate) else {
                    stderr.push(format!("Option --{name} needs a value and was ignored."));
                    i += 1;
                    continue;
                };
                if opt.kind() == Kind::Int {
                    match java_parse_int(text) {
                        Some(number) => state.world = number,
                        None => {
                            stderr.push(format!(
                                "Option --{name} needs a whole number, not '{text}'."
                            ));
                            return ParseResult {
                                state,
                                outcome: ParseOutcome::BadInt {
                                    option: name.to_owned(),
                                    value: text.to_owned(),
                                },
                                stdout: Vec::new(),
                                stderr,
                                exit_code: Some(1),
                            };
                        }
                    }
                } else {
                    state.set_text(opt, text);
                }
                candidate
            }
        };
        i += 1 + usize::from(consumed.is_some());
    }
    let stdout = passthru
        .iter()
        .map(|arg| format!("Passing to RL: {arg}"))
        .collect();
    ParseResult {
        state,
        outcome: ParseOutcome::Ok { passthru },
        stdout,
        stderr,
        exit_code: None,
    }
}

/// `s.equalsIgnoreCase("true") || s.equalsIgnoreCase("false")`. Java compares each char's
/// upper case, so U+017F (long s, which upper-cases to `S`) also matches the `s` of `false`.
fn is_bool_word(s: &str) -> bool {
    equals_ignore_case(s, "true") || equals_ignore_case(s, "false")
}

fn equals_ignore_case(s: &str, ascii_word: &str) -> bool {
    s.chars().count() == ascii_word.chars().count()
        && s.chars()
            .zip(ascii_word.chars())
            .all(|(c, w)| c.eq_ignore_ascii_case(&w) || (w == 's' && c == '\u{17f}'))
}

/// First code unit of every BMP run of ten decimal digits (general category Nd, Unicode 10 as
/// in JDK 11); `Character.digit(char, 10)` accepts exactly these.
const DIGIT_ZEROS: [u16; 37] = [
    0x0030, 0x0660, 0x06F0, 0x07C0, 0x0966, 0x09E6, 0x0A66, 0x0AE6, 0x0B66, 0x0BE6, 0x0C66, 0x0CE6,
    0x0D66, 0x0DE6, 0x0E50, 0x0ED0, 0x0F20, 0x1040, 0x1090, 0x17E0, 0x1810, 0x1946, 0x19D0, 0x1A80,
    0x1A90, 0x1B50, 0x1BB0, 0x1C40, 0x1C50, 0xA620, 0xA8D0, 0xA900, 0xA9D0, 0xA9F0, 0xAA50, 0xABF0,
    0xFF10,
];

fn java_digit(unit: u16) -> Option<i64> {
    DIGIT_ZEROS
        .iter()
        .find_map(|zero| unit.checked_sub(*zero).filter(|digit| *digit < 10))
        .map(i64::from)
}

/// `Integer.valueOf(String)`: optional sign, then one or more decimal digits (each UTF-16 code
/// unit judged by `Character.digit`), within the int range.
fn java_parse_int(s: &str) -> Option<i32> {
    let mut units = s.encode_utf16().peekable();
    let negative = match units.peek() {
        Some(0x2D) => {
            units.next();
            true
        }
        Some(0x2B) => {
            units.next();
            false
        }
        _ => false,
    };
    let mut magnitude: i64 = 0;
    let mut digits = 0_usize;
    for unit in units {
        magnitude = magnitude * 10 + java_digit(unit)?;
        if magnitude > i64::from(i32::MAX) + 1 {
            return None;
        }
        digits += 1;
    }
    if digits == 0 {
        return None;
    }
    i32::try_from(if negative { -magnitude } else { magnitude }).ok()
}

/// `SeamJson.escapeString` for a non-null string: ASCII only, `"` and `\` escaped, every UTF-16
/// code unit outside 0x20..=0x7E as lower-case `\uXXXX`.
fn push_json_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            ' '..='~' => out.push(c),
            _ => {
                let mut units = [0_u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
        }
    }
    out.push('"');
}

fn push_json_opt(out: &mut String, s: Option<&str>) {
    match s {
        Some(s) => push_json_string(out, s),
        None => out.push_str("null"),
    }
}

/// `OptionsParserSeam.linesJson`: the captured stream is every message plus a line break; it is
/// split at `\r?\n` and the empty piece after the last break is dropped. (The line break is
/// `\n`; it only matters for a message ending in a bare `\r`.)
fn push_lines_json(out: &mut String, messages: &[String]) {
    let mut raw = String::new();
    for message in messages {
        raw.push_str(message);
        raw.push('\n');
    }
    out.push('[');
    if !raw.is_empty() {
        let mut pieces: Vec<&str> = raw.split('\n').collect();
        pieces.pop();
        for (index, piece) in pieces.into_iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            push_json_string(out, piece.strip_suffix('\r').unwrap_or(piece));
        }
    }
    out.push(']');
}

fn push_json_bool(out: &mut String, key: &str, value: bool) {
    let _ = write!(out, ",\"{key}\":{value}");
}

fn render(result: &ParseResult) -> String {
    let state = &result.state;
    let mut out = String::with_capacity(512);
    out.push_str("{\"fields\":{\"rsdump\":");
    push_json_opt(&mut out, state.rsdump.as_deref());
    push_json_bool(&mut out, "noPlugins", state.no_plugins);
    push_json_bool(&mut out, "incognito", state.incognito);
    push_json_bool(&mut out, "safeLaunch", state.safe_launch);
    push_json_bool(&mut out, "min", state.min);
    push_json_bool(&mut out, "noMusic", state.no_music);
    out.push_str(",\"proxy\":");
    push_json_opt(&mut out, state.proxy.as_deref());
    out.push_str(",\"port\":");
    push_json_opt(&mut out, state.port.as_deref());
    push_json_bool(&mut out, "disableMouseHook", state.disable_mouse_hook);
    out.push_str(",\"legacyLogin\":");
    push_json_opt(&mut out, state.legacy_login.as_deref());
    out.push_str(",\"jagexLogin\":");
    push_json_opt(&mut out, state.jagex_login.as_deref());
    push_json_bool(&mut out, "runInjector", state.run_injector);
    out.push_str(",\"targetBootstrap\":");
    push_json_opt(&mut out, state.target_bootstrap.as_deref());
    let _ = write!(out, ",\"world\":{}", state.world);
    push_json_bool(&mut out, "autoEnterGame", state.auto_enter_game);
    out.push_str("},\"passthru\":");
    match &result.outcome {
        ParseOutcome::Ok { passthru } => {
            out.push('[');
            for (index, arg) in passthru.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                push_json_string(&mut out, arg);
            }
            out.push(']');
        }
        ParseOutcome::Help | ParseOutcome::BadInt { .. } => out.push_str("null"),
    }
    out.push_str(",\"stdout\":");
    push_lines_json(&mut out, &result.stdout);
    out.push_str(",\"stderr\":");
    push_lines_json(&mut out, &result.stderr);
    match result.exit_code {
        Some(code) => {
            let _ = write!(out, ",\"exitCode\":{code}");
        }
        None => out.push_str(",\"exitCode\":null"),
    }
    out.push('}');
    out
}

/// Port of `parse` (`base-api/src/main/java/com/tonic/seams/OptionsParserSeam.java:21`).
pub fn parse(args_json: String) -> Result<String, String> {
    match serde_json::from_str::<Vec<String>>(&args_json) {
        Ok(args) => Ok(render(&parse_options(&args))),
        Err(_) => Ok(String::from("{\"invalidInput\":\"args\"}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> ParseResult {
        let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        parse_options(&args)
    }

    fn passthru(result: &ParseResult) -> Vec<&str> {
        match &result.outcome {
            ParseOutcome::Ok { passthru } => passthru.iter().map(String::as_str).collect(),
            other => panic!("unexpected outcome {other:?}"),
        }
    }

    #[test]
    fn defaults_match_java() {
        let result = run(&[]);
        assert_eq!(result.state, VitaLiteOptionsState::default());
        assert_eq!(result.state.world, -1);
        assert!(result.state.auto_enter_game);
        assert_eq!(result.exit_code, None);
        assert!(result.stdout.is_empty() && result.stderr.is_empty());
    }

    #[test]
    fn world_accepts_signs_and_leading_zeros() {
        assert_eq!(run(&["--world=+5"]).state.world, 5);
        assert_eq!(run(&["--world=007"]).state.world, 7);
        assert_eq!(run(&["--world=-0"]).state.world, 0);
        assert_eq!(run(&["--world=-2147483648"]).state.world, i32::MIN);
        assert_eq!(run(&["--world", "2147483647"]).state.world, i32::MAX);
        assert_eq!(run(&["--world=\u{663}\u{660}\u{662}"]).state.world, 302);
    }

    #[test]
    fn world_rejects_what_integer_value_of_rejects() {
        for bad in [
            "",
            "+",
            "-",
            " 5",
            "5 ",
            "1.5",
            "2147483648",
            "-2147483649",
            "0x10",
            "\u{b2}",
            "\u{2212}3",
            "\u{1d7d1}",
        ] {
            let result = run(&[&format!("--world={bad}")]);
            assert_eq!(
                result.outcome,
                ParseOutcome::BadInt {
                    option: "world".into(),
                    value: bad.into()
                },
                "{bad:?}"
            );
            assert_eq!(result.exit_code, Some(1));
            assert_eq!(
                result.stderr,
                vec![format!("Option --world needs a whole number, not '{bad}'.")]
            );
            assert!(result.stdout.is_empty());
        }
    }

    #[test]
    fn negative_value_is_not_consumed() {
        let result = run(&["--world", "-1"]);
        assert_eq!(
            result.stderr,
            vec!["Option --world needs a value and was ignored."]
        );
        assert_eq!(passthru(&result), vec!["-1"]);
        assert_eq!(result.stdout, vec!["Passing to RL: -1"]);
        assert_eq!(result.state.world, -1);
    }

    #[test]
    fn flag_takes_only_a_boolean_word() {
        let result = run(&["-min", "yes", "-noMusic", "false", "-noPlugins", "TRUE"]);
        assert!(result.state.min && result.state.no_plugins && !result.state.no_music);
        assert!(result.stdout.is_empty());
        assert!(!run(&["-autoEnterGame", "false"]).state.auto_enter_game);
        assert!(!run(&["--min=banana"]).state.min);
        assert!(run(&["--min=TRUE"]).state.min);
        // U+017F upper-cases to `S`, so Java takes it as the word "false" and consumes it.
        assert!(!run(&["-min", "fal\u{17f}e"]).state.min);
        assert!(run(&["-min", "tr\u{17f}ue"]).state.min);
    }

    #[test]
    fn unknown_options_pass_through_with_their_value() {
        let result = run(&[
            "--foo",
            "bar",
            "-Dx=y",
            "--",
            "-",
            "---x",
            "--foo=bar",
            "-min",
            "hello",
        ]);
        assert_eq!(
            passthru(&result),
            vec!["--foo", "bar", "-Dx=y", "--", "-", "---x", "--foo=bar"]
        );
        assert_eq!(result.stdout.len(), 7);
        assert!(result.state.min);
        assert_eq!(passthru(&run(&["-help=foo"])), vec!["-help=foo"]);
    }

    #[test]
    fn help_keeps_the_state_and_drops_passthru() {
        let result = run(&[
            "-min", "--foo", "bar", "--world", "5", "-help", "--world", "abc",
        ]);
        assert_eq!(result.outcome, ParseOutcome::Help);
        assert_eq!(result.exit_code, Some(0));
        assert!(result.state.min);
        assert_eq!(result.state.world, 5);
        assert_eq!(result.stdout, help_lines());
        assert_eq!(help_lines().len(), 15);
    }

    #[test]
    fn last_option_wins() {
        let result = run(&[
            "--proxy",
            "a:1",
            "--proxy=b:2",
            "-world",
            "301",
            "--world=302",
        ]);
        assert_eq!(result.state.proxy.as_deref(), Some("b:2"));
        assert_eq!(result.state.world, 302);
    }

    #[test]
    fn seam_rejects_input_that_is_not_an_array_of_strings() {
        for bad in [
            "",
            "null",
            "{}",
            "[1]",
            "[null]",
            "[\"-min\"",
            "[\"-min\"] x",
            "[\"-min\",]",
        ] {
            assert_eq!(
                parse(bad.to_owned()),
                Ok("{\"invalidInput\":\"args\"}".to_owned()),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn seam_escapes_like_seam_json_and_splits_lines() {
        let json = parse(
            "[\"--proxy=h\\u00e9\\\"\\\\\\ud83d\\ude00\\u007f\", \"-x\\ny\\r\\nz\\n\"]".to_owned(),
        );
        let expected = concat!(
            "{\"fields\":{\"rsdump\":null,\"noPlugins\":false,\"incognito\":false,\"safeLaunch\":false,",
            "\"min\":false,\"noMusic\":false,\"proxy\":\"h\\u00e9\\\"\\\\\\ud83d\\ude00\\u007f\",\"port\":null,",
            "\"disableMouseHook\":false,\"legacyLogin\":null,\"jagexLogin\":null,\"runInjector\":false,",
            "\"targetBootstrap\":null,\"world\":-1,\"autoEnterGame\":true},\"passthru\":[\"-x\\u000ay\\u000d\\u000az\\u000a\"],",
            "\"stdout\":[\"Passing to RL: -x\",\"y\",\"z\",\"\"],\"stderr\":[],\"exitCode\":null}"
        );
        assert_eq!(json, Ok(expected.to_owned()));
    }

    #[test]
    fn seam_reports_exit_code_and_null_passthru() {
        let json = parse("[\"--world\",\"abc\"]".to_owned()).unwrap_or_default();
        assert!(json.contains("\"passthru\":null"));
        assert!(json.contains("\"stderr\":[\"Option --world needs a whole number, not 'abc'.\"]"));
        assert!(json.ends_with("\"exitCode\":1}"));
    }
}
