//! The Rust port of `plugins/src/main/java/com/tonic/seams/ProfilesSeam.java` (covering
//! `ProfilesSession.java`, `data/{Profile,JagexAccount,JagexAccountCharacter,ProfileRef}.java`,
//! `util/{OS,GsonUtil}.java`, and the device-id key derivation it inlines).
//!
//! `scenario` runs a script of store operations against a throwaway `profiles.db` in a work
//! directory and reports what the store holds afterwards, what threw, and the two files' state.
//! Gson, AES, Base64 and the Java exception texts are reproduced as the originals produce them,
//! because the recorded output is compared exactly.

#![forbid(unsafe_code)]

use indexmap::IndexMap as LinkedHashMap;
use std::fs;
use std::path::{Path, PathBuf};

use aes::{Aes128, Aes192, Aes256};
use cbc::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
use sha2::{Digest, Sha256};

type Aes128CbcEnc = cbc::Encryptor<Aes128>;
type Aes128CbcDec = cbc::Decryptor<Aes128>;
type Aes192CbcEnc = cbc::Encryptor<Aes192>;
type Aes192CbcDec = cbc::Decryptor<Aes192>;
type Aes256CbcEnc = cbc::Encryptor<Aes256>;
type Aes256CbcDec = cbc::Decryptor<Aes256>;

const FILE_NAME: &str = "profiles.db";
const VERSION: i64 = 2;
const NAME_SEPARATOR: &str = " / ";
const UNNAMED: &str = "{No Name}";
/// `DeviceID.UNKNOWN_DEVICE_ID`: what the probe leaves when it cannot read a device id.
const UNKNOWN_DEVICE_ID: &str = "12345678-0000-0000-0000-123456789012";

/// Port of `scenario` (`plugins/src/main/java/com/tonic/seams/ProfilesSeam.java:97`).
pub fn scenario(
    work_dir: String,
    base64_key: Option<String>,
    script_json: String,
) -> Result<String, String> {
    let dir = PathBuf::from(&work_dir);
    let script = gson_parse(&script_json).map_err(|e| e.to_string_text())?;
    let script = as_object(&script).map_err(|e| e.to_string_text())?;

    let key = derive_key(base64_key.as_deref());
    let file = dir.join(FILE_NAME);
    let backup = dir.join(format!("{FILE_NAME}.bak"));
    let tmp = dir.join(format!("{FILE_NAME}.tmp"));

    let mut result = JsonObject::new();
    let mut events: Vec<String> = Vec::new();
    let fail = |result: &mut JsonObject, e: &std::io::Error| {
        error_result(result, &events, &java_exception(e), &file, &backup, &key)
    };

    if let Err(e) = fs::create_dir_all(&dir) {
        return Ok(format!(
            "{{\"setup\":{}}}",
            gson_to_json_string(&format!("{e}"))
        ));
    }
    // Files.deleteIfExists on each leftover: an empty directory goes, anything else errors.
    for path in [&file, &backup, &tmp] {
        let is_dir = path.symlink_metadata().map(|m| m.is_dir()).unwrap_or(false);
        let removed = if is_dir {
            fs::remove_dir(path)
        } else {
            fs::remove_file(path)
        };
        if let Err(e) = removed
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Ok(format!(
                "{{\"setup\":{}}}",
                gson_to_json_string(&format!("{e}"))
            ));
        }
    }

    // The initial files.
    let mut writes: Vec<(&Path, Vec<u8>)> = Vec::new();
    if let Some(initial) = script.get("file").filter(|v| !v.is_null()) {
        writes.push((&file, initial.as_string_lossy().into_bytes()));
    }
    if let Some(initial) = script.get("backup").filter(|v| !v.is_null()) {
        writes.push((&backup, initial.as_string_lossy().into_bytes()));
    }
    if let Some(hex) = script.get("fileHex").filter(|v| !v.is_null()) {
        writes.push((&file, hex_bytes(&hex.as_string_lossy())));
    }
    for (path, bytes) in writes {
        if let Err(e) = fs::write(path, bytes) {
            return Ok(fail(&mut result, &e));
        }
    }
    let flag = |name: &str| script.get(name).map(|v| v.as_bool()).unwrap_or(false);
    if flag("backupDir")
        && let Err(e) = fs::create_dir(&backup)
    {
        return Ok(fail(&mut result, &e));
    }
    if flag("tmpDir")
        && let Err(e) = fs::create_dir(&tmp)
    {
        return Ok(fail(&mut result, &e));
    }
    if flag("fileIsDir")
        && let Err(e) = fs::create_dir(&file)
    {
        return Ok(fail(&mut result, &e));
    }
    if flag("backupDangling") {
        #[cfg(unix)]
        {
            let target = dir.join("no-such-dir").join("x");
            let _ = std::os::unix::fs::symlink(&target, &backup);
        }
        #[cfg(windows)]
        {
            let target = dir.join("no-such-dir").join("x");
            let _ = std::os::windows::fs::symlink_file(&target, &backup);
        }
    }
    if script
        .get("readonlyFile")
        .map(|v| v.as_bool())
        .unwrap_or(false)
        && let Ok(meta) = fs::metadata(&file)
    {
        let mut perms = meta.permissions();
        perms.set_readonly(true);
        let _ = fs::set_permissions(&file, perms);
    }

    let mut store = Store::new(file.clone(), key.clone());

    let fresh_load = script.get("freshLoad").map(|v| v.as_bool()).unwrap_or(true);
    if fresh_load {
        store.load_profiles_from_file();
        events.push("load".to_string());
    }

    let mut last: Option<JavaError> = None;
    if let Some(ops) = script.get("ops").and_then(|v| v.as_array()) {
        for element in ops {
            let op = match as_object(element) {
                Ok(op) => op,
                Err(e) => {
                    last = Some(e);
                    break;
                }
            };
            let name = match op.get("op") {
                Some(value) => value.as_string_lossy(),
                None => {
                    last = Some(JavaError::new(
                        "java.lang.NullPointerException",
                        Some("Cannot invoke \"com.google.gson.JsonElement.getAsString()\" because \"value\" is null".to_string()),
                    ));
                    break;
                }
            };
            match run_op(&mut store, op, &name) {
                Ok(detail) => events.push(match detail {
                    Some(detail) => format!("{name}:{detail}"),
                    None => name,
                }),
                Err(e) => {
                    events.push(format!("{name}!{}", e.class));
                    last = Some(e);
                    break;
                }
            }
        }
    }

    Ok(finish(
        &mut result,
        &events,
        last.as_ref(),
        &store,
        &file,
        &backup,
        &key,
    ))
}

// ---------------------------------------------------------------------------------------------
// The script's operations
// ---------------------------------------------------------------------------------------------

/// `JsonElement.getAsString`, or Java's `null` for an absent or JSON null field.
fn op_text(op: &JsonObject, name: &str) -> Option<String> {
    match op.get(name) {
        None | Some(JsonValue::Null) => None,
        Some(value) => Some(value.as_string_lossy()),
    }
}

fn run_op(store: &mut Store, op: &JsonObject, name: &str) -> Result<Option<String>, JavaError> {
    match name {
        "load" => {
            store.load_profiles_from_file();
            Ok(None)
        }
        "check" => {
            store.check_new_name(op_text(op, "name").as_deref())?;
            Ok(None)
        }
        "updateLegacy" => {
            let identifier = op_text(op, "identifier");
            let profile = read_profile_raw(op.get("profile"), "$")?;
            store.update_legacy(identifier.as_deref(), profile.as_ref())?;
            Ok(None)
        }
        "removeLegacy" => Ok(Some(
            store
                .remove_legacy(op_text(op, "identifier").as_deref())?
                .to_string(),
        )),
        "addJagex" => {
            let account = read_account_raw(op.get("account"), "$")?;
            store.add_jagex(account.as_ref())?;
            Ok(None)
        }
        "updateJagex" => {
            let label = op_text(op, "label");
            let account = read_account_raw(op.get("account"), "$")?;
            store.update_jagex(label.as_deref(), account.as_ref())?;
            Ok(None)
        }
        "removeJagex" => Ok(Some(
            store
                .remove_jagex(op_text(op, "label").as_deref())?
                .to_string(),
        )),
        "getJagex" => Ok(Some(
            match store.get_jagex_account(op_text(op, "label").as_deref()) {
                Some(account) => gson_write_account(&account),
                None => "null".to_string(),
            },
        )),
        "findRef" => Ok(Some(match store.find_ref(op_text(op, "key").as_deref()) {
            Some(reference) => format!("{}={}", reference.key(), reference.name),
            None => "null".to_string(),
        })),
        "findRefByName" => Ok(Some(
            match store.find_ref_by_name(op_text(op, "name").as_deref()) {
                Some(reference) => format!("{}={}", reference.key(), reference.name),
                None => "null".to_string(),
            },
        )),
        "profileNames" => Ok(Some(gson_write_strings(&store.profile_names()))),
        "refs" => {
            let mut out = String::from("[");
            for (n, reference) in store.profile_refs().iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                let id = match &reference.id {
                    Some(id) => format!("\"{}\"", gson_escape(id)),
                    None => "null".to_string(),
                };
                out.push_str(&format!(
                    "[\"{}\",{},\"{}\",\"{}\"]",
                    reference.kind.name(),
                    id,
                    gson_escape(&reference.name),
                    gson_escape(&reference.key())
                ));
            }
            out.push(']');
            Ok(Some(out))
        }
        "getLegacy" => Ok(Some(gson_write_legacy(&store.legacy))),
        "getJagexList" => Ok(Some(gson_write_jagex(&store.jagex))),
        _ => Err(JavaError::new(
            "java.lang.IllegalArgumentException",
            Some(format!("unknown op {name}")),
        )),
    }
}

// ---------------------------------------------------------------------------------------------
// The store
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
struct Profile {
    identifier: Option<String>,
    is_jagex_account: bool,
    username: Option<String>,
    password: Option<String>,
    character_name: Option<String>,
    session_id: Option<String>,
    character_id: Option<String>,
    bank_pin: Option<String>,
}

impl Profile {
    /// Java `normalized`: every null string becomes "".
    fn normalized(&self) -> Profile {
        let some = |v: &Option<String>| Some(v.clone().unwrap_or_default());
        Profile {
            identifier: some(&self.identifier),
            is_jagex_account: self.is_jagex_account,
            username: some(&self.username),
            password: some(&self.password),
            character_name: some(&self.character_name),
            session_id: some(&self.session_id),
            character_id: some(&self.character_id),
            bank_pin: some(&self.bank_pin),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Character {
    account_id: Option<String>,
    display_name: Option<String>,
    bank_pin: Option<String>,
}

impl Character {
    fn is_named(&self) -> bool {
        matches!(&self.display_name, Some(name) if !name.is_empty())
    }

    fn entry_name(&self, label: &str) -> String {
        let shown = if self.is_named() {
            self.display_name.clone().unwrap_or_default()
        } else {
            format!(
                "{UNNAMED} ({})",
                self.account_id.as_deref().unwrap_or("null")
            )
        };
        format!("{label} / {shown}")
    }
}

/// A character as the store holds it; a `None` slot only exists transiently while an
/// operation's account is copied, where Java's `copy()` throws on it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Account {
    label: Option<String>,
    session_id: Option<String>,
    characters: Option<Vec<Option<Character>>>,
    selected_character_id: Option<String>,
}

impl Account {
    /// Java `copy()`: keeps nulls, and throws `NullPointerException` on a null list or element.
    fn copied(&self) -> Result<Account, JavaError> {
        let list = self.characters.as_ref().ok_or_else(npe)?;
        let mut copied = Vec::with_capacity(list.len());
        for slot in list {
            copied.push(Some(slot.as_ref().ok_or_else(npe)?.clone()));
        }
        Ok(Account {
            characters: Some(copied),
            ..self.clone()
        })
    }

    fn normalized(&self) -> Account {
        let some = |v: &Option<String>| Some(v.clone().unwrap_or_default());
        let mut characters = Vec::new();
        if let Some(list) = &self.characters {
            for slot in list.iter().flatten() {
                // Java keeps a character whose accountId is "" (the initializer); only an
                // explicit JSON null is filtered out.
                if let Some(account_id) = &slot.account_id {
                    characters.push(Some(Character {
                        account_id: Some(account_id.clone()),
                        display_name: if slot.is_named() {
                            slot.display_name.clone()
                        } else {
                            None
                        },
                        bank_pin: Some(slot.bank_pin.clone().unwrap_or_default()),
                    }));
                }
            }
        }
        Account {
            label: some(&self.label),
            session_id: some(&self.session_id),
            selected_character_id: some(&self.selected_character_id),
            characters: Some(characters),
        }
    }
}

/// A bare `NullPointerException`, as the original's dereferences throw.
fn npe() -> JavaError {
    JavaError::new("java.lang.NullPointerException", None)
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Legacy,
    Jagex,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Legacy => "LEGACY",
            Kind::Jagex => "JAGEX",
        }
    }
}

#[derive(Clone)]
struct ProfileRef {
    kind: Kind,
    id: Option<String>,
    name: String,
}

impl ProfileRef {
    fn key(&self) -> String {
        let prefix = match self.kind {
            Kind::Legacy => "legacy:",
            Kind::Jagex => "jagex:",
        };
        format!("{prefix}{}", self.id.as_deref().unwrap_or("null"))
    }
}

struct Store {
    file: PathBuf,
    backup: PathBuf,
    key: StoreKey,
    legacy: Vec<Profile>,
    jagex: Vec<Account>,
    load_error: Option<String>,
    migrated: bool,
}

impl Store {
    fn new(file: PathBuf, key: StoreKey) -> Store {
        let backup = file.with_file_name(format!(
            "{}{}",
            file.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            ".bak"
        ));
        Store {
            file,
            backup,
            key,
            legacy: Vec::new(),
            jagex: Vec::new(),
            load_error: None,
            migrated: false,
        }
    }

    fn load_profiles_from_file(&mut self) {
        self.legacy.clear();
        self.jagex.clear();
        self.load_error = None;
        self.migrated = false;

        // Files.exists swallows every error and answers false.
        if fs::metadata(&self.file).is_err() {
            return;
        }
        let enc = match read_file_text(&self.file) {
            Ok(text) => java_trim(&text).to_string(),
            Err(error) => {
                self.load_error = Some(format!(
                    "Couldn't read {}: {}",
                    win_path(&self.file),
                    error.message.unwrap_or_default()
                ));
                return;
            }
        };
        if enc.is_empty() {
            return;
        }
        match self.load_body(&enc) {
            Ok(()) => {}
            Err(e) => {
                self.legacy.clear();
                self.jagex.clear();
                self.load_error = Some(format!(
                    "Couldn't decrypt or read profiles.db: {}",
                    e.chain_text()
                ));
            }
        }
    }

    fn load_body(&mut self, enc: &str) -> Result<(), JavaError> {
        let plain = self.decrypt(enc)?;
        let root = gson_parse(&plain)?;
        match &root {
            JsonValue::Array(items) => {
                self.migrate(items)?;
                self.migrated = true;
            }
            JsonValue::Object(object) => self.read(object)?,
            _ => {
                return Err(JavaError::new(
                    "com.google.gson.JsonParseException",
                    Some("profiles.db holds neither a list nor an object".to_string()),
                ));
            }
        }
        Ok(())
    }

    fn read(&mut self, root: &JsonObject) -> Result<(), JavaError> {
        let version = match root.get("version") {
            Some(value) => value.get_as_int()?,
            None => -1,
        };
        if version != VERSION {
            return Err(JavaError::new(
                "com.google.gson.JsonParseException",
                Some(format!("unknown profiles.db version {version}")),
            ));
        }

        let legacy_root = root.get("legacy").cloned().unwrap_or(JsonValue::Null);
        for profile in bind_profile_list(&legacy_root)?.into_iter().flatten() {
            self.legacy.push(profile.normalized());
        }

        let jagex_root = root.get("jagex").cloned().unwrap_or(JsonValue::Null);
        for account in bind_account_list(&jagex_root)?.into_iter().flatten() {
            self.jagex.push(account.normalized());
        }
        Ok(())
    }

    fn migrate(&mut self, root: &[JsonValue]) -> Result<(), JavaError> {
        let profiles = bind_profiles_json(root)?;
        let mut by_session: LinkedHashMap<String, Vec<Profile>> = LinkedHashMap::new();
        for profile in profiles.into_iter().flatten() {
            let normalized = profile.normalized();
            if normalized.is_jagex_account {
                by_session
                    .entry(normalized.session_id.clone().unwrap_or_default())
                    .or_default()
                    .push(normalized);
            } else {
                self.legacy.push(normalized);
            }
        }
        for (session, mut members) in by_session {
            members.sort_by(|a, b| {
                java_compare_ignore_case(
                    a.identifier.as_deref().unwrap_or(""),
                    b.identifier.as_deref().unwrap_or(""),
                )
            });
            let mut characters: Vec<Option<Character>> = Vec::new();
            for member in &members {
                let character_id = member.character_id.clone().unwrap_or_default();
                if !characters
                    .iter()
                    .flatten()
                    .any(|c| c.account_id.as_deref() == Some(character_id.as_str()))
                {
                    let name = match member.character_name.as_deref() {
                        None | Some("") => None,
                        Some(name) => Some(name.to_string()),
                    };
                    characters.push(Some(Character {
                        account_id: Some(character_id),
                        display_name: name,
                        bank_pin: member.bank_pin.clone(),
                    }));
                }
            }
            let selected = characters
                .first()
                .and_then(|c| c.as_ref())
                .and_then(|c| c.account_id.clone())
                .unwrap_or_default();
            self.jagex.push(Account {
                label: members[0].identifier.clone(),
                session_id: Some(session),
                characters: Some(characters),
                selected_character_id: Some(selected),
            });
        }
        Ok(())
    }

    fn save(&mut self) -> Result<(), JavaError> {
        let mut root = JsonObject::new();
        root.insert(
            "version".to_string(),
            JsonValue::Number(VERSION.to_string()),
        );
        root.insert(
            "legacy".to_string(),
            JsonValue::Raw(gson_write_legacy(&self.legacy)),
        );
        root.insert(
            "jagex".to_string(),
            JsonValue::Raw(gson_write_jagex(&self.jagex)),
        );
        let json = gson_write_object(&root);
        let enc = self.encrypt(&json)?;

        // Files.createDirectories(file.getParent()): a bare file name has no parent.
        match self.file.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => {
                fs::create_dir_all(parent).map_err(|e| path_exception(&e, &win_path(parent)))?;
            }
            _ => return Err(npe()),
        }
        if self.migrated && self.file.exists() && !self.backup.exists() {
            if self
                .backup
                .symlink_metadata()
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false)
            {
                return Err(JavaError::new(
                    "java.nio.file.FileAlreadyExistsException",
                    Some(win_path(&self.backup)),
                ));
            }
            fs::copy(&self.file, &self.backup).map_err(|e| {
                path_exception2(
                    &e,
                    &format!("{} -> {}", win_path(&self.file), win_path(&self.backup)),
                )
            })?;
        }
        let temp = self.file.with_file_name(format!(
            "{}{}",
            self.file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            ".tmp"
        ));
        fs::write(&temp, enc.as_bytes()).map_err(|e| path_exception(&e, &win_path(&temp)))?;
        let move_failed = |e: &std::io::Error| {
            path_exception2(
                e,
                &format!("{} -> {}", win_path(&temp), win_path(&self.file)),
            )
        };
        // fs::rename is the plain replace-move; an atomic move within one directory is
        // never unsupported there, so a failure is reported, not retried.
        fs::rename(&temp, &self.file).map_err(|e| move_failed(&e))?;
        self.migrated = false;
        Ok(())
    }

    /// Runs `save`, rolling the in-memory change back only on an `IOException`, as Java does:
    /// a `RuntimeException` from encryption leaves the mutation in place.
    fn save_or(&mut self, rollback: impl FnOnce(&mut Store)) -> Result<(), JavaError> {
        match self.save() {
            Ok(()) => Ok(()),
            Err(e) if is_io_error(&e) => {
                rollback(self);
                Err(e)
            }
            Err(e) => Err(e),
        }
    }

    fn require_readable(&self) -> Result<(), JavaError> {
        match &self.load_error {
            Some(error) => Err(JavaError::new(
                "java.lang.IllegalStateException",
                Some(format!(
                    "profiles.db could not be read, so it is not changed: {error}"
                )),
            )),
            None => Ok(()),
        }
    }

    fn require_free_name(&self, name: Option<&str>, except: Option<&str>) -> Result<(), JavaError> {
        let name = match name {
            Some(name) if !java_trim(name).is_empty() => name,
            _ => {
                return Err(JavaError::new(
                    "java.lang.IllegalArgumentException",
                    Some("Enter a name".to_string()),
                ));
            }
        };
        if Some(name) == except {
            return Ok(());
        }
        if name.contains(NAME_SEPARATOR) {
            return Err(JavaError::new(
                "java.lang.IllegalArgumentException",
                Some(format!("A name cannot contain \"{NAME_SEPARATOR}\"")),
            ));
        }
        if self.legacy_index(Some(name)) >= 0 || self.jagex_index(Some(name)) >= 0 {
            return Err(JavaError::new(
                "java.lang.IllegalArgumentException",
                Some(format!("A profile named \"{name}\" already exists")),
            ));
        }
        Ok(())
    }

    fn check_new_name(&self, name: Option<&str>) -> Result<(), JavaError> {
        self.require_readable()?;
        self.require_free_name(name, None)
    }

    fn update_legacy(
        &mut self,
        identifier: Option<&str>,
        updated: Option<&Profile>,
    ) -> Result<(), JavaError> {
        self.require_readable()?;
        let index = self.require_legacy_index(identifier)?;
        let updated = updated.ok_or_else(npe)?;
        self.require_free_name(updated.identifier.as_deref(), identifier)?;
        let previous = std::mem::replace(&mut self.legacy[index], updated.clone());
        self.save_or(|store| store.legacy[index] = previous)
    }

    fn remove_legacy(&mut self, identifier: Option<&str>) -> Result<bool, JavaError> {
        self.require_readable()?;
        let index = self.legacy_index(identifier);
        if index < 0 {
            return Ok(false);
        }
        let index = index as usize;
        let removed = self.legacy.remove(index);
        self.save_or(|store| store.legacy.insert(index, removed))?;
        Ok(true)
    }

    fn add_jagex(&mut self, account: Option<&Account>) -> Result<(), JavaError> {
        self.require_readable()?;
        let account = account.ok_or_else(npe)?;
        self.require_free_name(account.label.as_deref(), None)?;
        let copied = account.copied()?;
        self.jagex.push(copied);
        self.save_or(|store| {
            store.jagex.pop();
        })
    }

    fn update_jagex(
        &mut self,
        label: Option<&str>,
        updated: Option<&Account>,
    ) -> Result<(), JavaError> {
        self.require_readable()?;
        let index = self.require_jagex_index(label)?;
        let updated = updated.ok_or_else(npe)?;
        self.require_free_name(updated.label.as_deref(), label)?;
        let copied = updated.copied()?;
        let previous = std::mem::replace(&mut self.jagex[index], copied);
        self.save_or(|store| store.jagex[index] = previous)
    }

    fn remove_jagex(&mut self, label: Option<&str>) -> Result<bool, JavaError> {
        self.require_readable()?;
        let index = self.jagex_index(label);
        if index < 0 {
            return Ok(false);
        }
        let index = index as usize;
        let removed = self.jagex.remove(index);
        self.save_or(|store| store.jagex.insert(index, removed))?;
        Ok(true)
    }

    fn get_jagex_account(&self, label: Option<&str>) -> Option<Account> {
        let index = self.jagex_index(label);
        (index >= 0)
            .then(|| self.jagex[index as usize].copied().ok())
            .flatten()
    }

    fn profile_refs(&self) -> Vec<ProfileRef> {
        let mut refs = Vec::new();
        for profile in &self.legacy {
            refs.push(ProfileRef {
                kind: Kind::Legacy,
                name: profile
                    .identifier
                    .clone()
                    .unwrap_or_else(|| "null".to_string()),
                id: profile.identifier.clone(),
            });
        }
        for account in &self.jagex {
            if let Some(list) = &account.characters {
                for character in list.iter().flatten() {
                    refs.push(ProfileRef {
                        kind: Kind::Jagex,
                        id: character.account_id.clone(),
                        name: character.entry_name(account.label.as_deref().unwrap_or("null")),
                    });
                }
            }
        }
        refs
    }

    fn find_ref(&self, key: Option<&str>) -> Option<ProfileRef> {
        let key = key?;
        self.profile_refs().into_iter().find(|r| r.key() == key)
    }

    fn find_ref_by_name(&self, name: Option<&str>) -> Option<ProfileRef> {
        let name = name?;
        self.profile_refs().into_iter().find(|r| r.name == name)
    }

    fn profile_names(&self) -> Vec<String> {
        self.profile_refs().into_iter().map(|r| r.name).collect()
    }

    fn require_legacy_index(&self, identifier: Option<&str>) -> Result<usize, JavaError> {
        let index = self.legacy_index(identifier);
        if index < 0 {
            return Err(JavaError::new(
                "java.lang.IllegalArgumentException",
                Some(format!(
                    "No profile named \"{}\" is stored",
                    identifier.unwrap_or("null")
                )),
            ));
        }
        Ok(index as usize)
    }

    fn require_jagex_index(&self, label: Option<&str>) -> Result<usize, JavaError> {
        let index = self.jagex_index(label);
        if index < 0 {
            return Err(JavaError::new(
                "java.lang.IllegalArgumentException",
                Some(format!(
                    "No Jagex account named \"{}\" is stored",
                    label.unwrap_or("null")
                )),
            ));
        }
        Ok(index as usize)
    }

    fn legacy_index(&self, identifier: Option<&str>) -> i64 {
        self.legacy
            .iter()
            .position(|p| p.identifier.as_deref() == identifier)
            .map(|i| i as i64)
            .unwrap_or(-1)
    }

    fn jagex_index(&self, label: Option<&str>) -> i64 {
        self.jagex
            .iter()
            .position(|a| a.label.as_deref() == label)
            .map(|i| i as i64)
            .unwrap_or(-1)
    }

    fn encrypt(&self, plaintext: &str) -> Result<String, JavaError> {
        let key = secret_key(&self.key, "Encryption failed")?;
        let mut iv = [0u8; 16];
        getrandom::fill(&mut iv).map_err(|_| {
            JavaError::with_cause(
                "java.lang.RuntimeException",
                Some("Encryption failed".to_string()),
                JavaError::new("java.security.SecureRandom", None),
            )
        })?;
        let ciphertext = aes_cbc_encrypt(&key, &iv, plaintext.as_bytes())?;
        let mut combined = iv.to_vec();
        combined.extend_from_slice(&ciphertext);
        Ok(base64_encode(&combined))
    }

    fn decrypt(&self, base64: &str) -> Result<String, JavaError> {
        // The original decodes the data, then the key (and makes its spec), and only then
        // copies the IV out of the combined bytes.
        let combined = base64_decode(base64).map_err(wrap_decrypt)?;
        let key = secret_key(&self.key, "Decryption failed")?;
        if combined.len() < 16 {
            return Err(JavaError::with_cause(
                "java.lang.RuntimeException",
                Some("Decryption failed".to_string()),
                JavaError::new(
                    "java.lang.ArrayIndexOutOfBoundsException",
                    Some(arraycopy_message(combined.len() as i64, 0, 16, "byte")),
                ),
            ));
        }
        let (iv, ct) = combined.split_at(16);
        let plain = aes_cbc_decrypt(&key, iv, ct)?;
        Ok(java_new_string(&plain))
    }
}

/// An operation's failure as the binding throws it: the exception's class and message. The cause
/// chain is not crossed (the store's load path already folds a cause into its load error text).
#[derive(Clone, Debug)]
pub struct OpError {
    pub class: String,
    pub message: Option<String>,
}

/// A live store for the host binding (`NativeProfiles`): one `ProfilesSession`, opened but not
/// loaded, exactly as the Java constructor leaves it. Operations arrive as the seam's op JSON and
/// answer as the seam's details; `state_json` is the held state the Java mirror is rebuilt from.
pub struct Session {
    store: Store,
}

impl Session {
    pub fn open(file: PathBuf, key: StoreKey) -> Session {
        Session {
            store: Store::new(file, key),
        }
    }

    /// One operation, as the seam's `runOp` runs it.
    pub fn apply(&mut self, op_json: &str) -> Result<Option<String>, OpError> {
        let mapped = |error: JavaError| OpError {
            class: error.class,
            message: error.message,
        };
        let op = gson_parse(op_json).map_err(mapped)?;
        let op = as_object(&op).map_err(mapped)?;
        let name = match op.get("op") {
            Some(value) => value.as_string_lossy(),
            None => {
                return Err(OpError {
                    class: "java.lang.NullPointerException".to_string(),
                    message: Some(
                        "Cannot invoke \"com.google.gson.JsonElement.getAsString()\" because \"value\" is null"
                            .to_string(),
                    ),
                });
            }
        };
        run_op(&mut self.store, op, &name).map_err(mapped)
    }

    /// The held state as JSON: legacy profiles, Jagex accounts, the load error and the migrated flag.
    pub fn state_json(&self) -> String {
        let load_error = match &self.store.load_error {
            Some(text) => gson_to_json_string(text),
            None => "null".to_string(),
        };
        format!(
            "{{\"legacy\":{},\"jagex\":{},\"loadError\":{},\"migrated\":{}}}",
            gson_write_legacy(&self.store.legacy),
            gson_write_jagex(&self.store.jagex),
            load_error,
            self.store.migrated
        )
    }
}

// ---------------------------------------------------------------------------------------------
// The result JSON
// ---------------------------------------------------------------------------------------------

fn finish(
    result: &mut JsonObject,
    events: &[String],
    last: Option<&JavaError>,
    store: &Store,
    file: &Path,
    backup: &Path,
    key: &StoreKey,
) -> String {
    result.insert(
        "events".to_string(),
        JsonValue::Raw(json_string_array(events)),
    );

    result.insert(
        "legacy".to_string(),
        JsonValue::Raw(gson_write_legacy(&store.legacy)),
    );
    result.insert(
        "jagex".to_string(),
        JsonValue::Raw(gson_write_jagex(&store.jagex)),
    );
    if let Some(text) = &store.load_error {
        result.insert("loadError".to_string(), JsonValue::String(text.clone()));
    }
    result.insert("backupExists".to_string(), JsonValue::Bool(backup.exists()));
    result.insert("migrated".to_string(), JsonValue::Bool(store.migrated));
    if let Some(text) = db_digest(file, key) {
        result.insert("dbSha256".to_string(), JsonValue::String(text));
    }

    if let Some(error) = last {
        result.insert(
            "exceptionClass".to_string(),
            JsonValue::String(error.class.clone()),
        );
        if let Some(message) = &error.message {
            result.insert(
                "exceptionMessage".to_string(),
                JsonValue::String(message.clone()),
            );
        }
    }

    let decrypted = decrypt_through_fresh_store(file, key);
    if !decrypted.is_null() {
        result.insert("decryptedPlaintext".to_string(), decrypted);
    }
    gson_write_object(result)
}

fn error_result(
    result: &mut JsonObject,
    events: &[String],
    error: &JavaError,
    file: &Path,
    backup: &Path,
    key: &StoreKey,
) -> String {
    result.insert(
        "events".to_string(),
        JsonValue::Raw(json_string_array(events)),
    );
    result.insert("legacy".to_string(), JsonValue::Raw("[]".to_string()));
    result.insert("jagex".to_string(), JsonValue::Raw("[]".to_string()));
    result.insert("backupExists".to_string(), JsonValue::Bool(backup.exists()));
    if let Some(text) = db_digest(file, key) {
        result.insert("dbSha256".to_string(), JsonValue::String(text));
    }
    result.insert(
        "exceptionClass".to_string(),
        JsonValue::String(error.class.clone()),
    );
    if let Some(message) = &error.message {
        result.insert(
            "exceptionMessage".to_string(),
            JsonValue::String(message.clone()),
        );
    }
    gson_write_object(result)
}

fn decrypt_through_fresh_store(file: &Path, key: &StoreKey) -> JsonValue {
    if !file.exists() {
        return JsonValue::Null;
    }
    let mut fresh = Store::new(file.to_path_buf(), key.clone());
    fresh.load_profiles_from_file();
    if let Some(error) = &fresh.load_error {
        return JsonValue::String(format!("loadError: {error}"));
    }
    let mut root = JsonObject::new();
    root.insert("version".to_string(), JsonValue::Number("2".to_string()));
    root.insert(
        "legacy".to_string(),
        JsonValue::Raw(gson_write_legacy(&fresh.legacy)),
    );
    root.insert(
        "jagex".to_string(),
        JsonValue::Raw(gson_write_jagex(&fresh.jagex)),
    );
    JsonValue::Raw(gson_write_object(&root))
}

/// The SHA-256 of what the file holds, independent of the random IV a save picks: the decrypted
/// plaintext when the key reads it, else the raw bytes, else null when there is no file.
fn db_digest(file: &Path, key: &StoreKey) -> Option<String> {
    if fs::metadata(file).is_err() {
        return None;
    }
    let raw = match fs::read(file) {
        Ok(raw) => raw,
        Err(e) => {
            let error = path_exception(&e, &win_path(file));
            return Some(format!("error: {}", error.to_string_text()));
        }
    };
    let mut plain = raw.clone();
    if let Ok(key) = key.bytes("") {
        let contents = java_trim(&java_new_string(&raw)).to_string();
        if let (Ok(combined), Ok(text)) =
            (base64_decode(&contents), decrypt_or_keep(&key, &contents))
        {
            let _ = combined;
            plain = text;
        }
    }
    let digest = Sha256::digest(&plain);
    let mut text = String::new();
    for byte in digest {
        text.push_str(&format!("{byte:02x}"));
    }
    Some(text)
}

/// The decrypted contents, or the contents themselves when they cannot be read.
fn decrypt_or_keep(key: &[u8], contents: &str) -> Result<Vec<u8>, JavaError> {
    let combined = base64_decode(contents)?;
    decrypt_raw(key, &combined)
}

/// Decrypts `raw` (a 16-byte IV, then the ciphertext) with `key`, without the wrapper errors.
fn decrypt_raw(key: &[u8], raw: &[u8]) -> Result<Vec<u8>, JavaError> {
    if raw.len() < 16 {
        return Err(JavaError::new(
            "java.lang.ArrayIndexOutOfBoundsException",
            None,
        ));
    }
    let (iv, ct) = raw.split_at(16);
    aes_cbc_decrypt(key, iv, ct)
}

fn hex_bytes(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i + 1 < bytes.len() {
        let hi = (bytes[i] as char).to_digit(16).unwrap_or(0);
        let lo = (bytes[i + 1] as char).to_digit(16).unwrap_or(0);
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    out
}

// ---------------------------------------------------------------------------------------------
// The key
// ---------------------------------------------------------------------------------------------

/// The key the store holds: the device key when the script passes none, else the text it gave,
/// decoded (and its length checked) only when a cipher uses it, as Java does.
/// `generateAESKey`'s derivation: Base64(SHA-256(device id)) — here the raw hash bytes.
pub fn key_from_device_id(device_id: &str) -> Vec<u8> {
    Sha256::digest(device_id.as_bytes()).to_vec()
}

fn derive_key(base64_key: Option<&str>) -> StoreKey {
    match base64_key {
        // The device probe itself is process-spawning and belongs to `device-id`; without a
        // key the port derives from the unknown id, which is what the probe leaves behind
        // when it cannot read one (the catch-branch text is unreachable in practice:
        // SHA-256 of that id succeeds).
        None => StoreKey::Raw(key_from_device_id(UNKNOWN_DEVICE_ID)),
        Some(text) => StoreKey::Text(text.to_string()),
    }
}

#[derive(Clone)]
pub enum StoreKey {
    /// Bytes the key already is (the device key's SHA-256).
    Raw(Vec<u8>),
    /// Base64 text from the script, decoded when a cipher first uses it.
    Text(String),
}

impl StoreKey {
    fn bytes(&self, failure: &str) -> Result<Vec<u8>, JavaError> {
        match self {
            StoreKey::Raw(bytes) => Ok(bytes.clone()),
            StoreKey::Text(text) => match base64_decode(text) {
                Ok(bytes) => Ok(bytes),
                Err(e) => Err(JavaError::with_cause(
                    "java.lang.RuntimeException",
                    Some(failure.to_string()),
                    e,
                )),
            },
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Java string and exception behaviour
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct JavaError {
    class: String,
    message: Option<String>,
    cause: Option<Box<JavaError>>,
}

impl JavaError {
    fn new(class: &str, message: Option<String>) -> JavaError {
        JavaError {
            class: class.to_string(),
            message,
            cause: None,
        }
    }

    fn with_cause(class: &str, message: Option<String>, cause: JavaError) -> JavaError {
        JavaError {
            class: class.to_string(),
            message,
            cause: Some(Box::new(cause)),
        }
    }

    /// `Throwable.toString` of the cause when there is one, else of this error.
    fn chain_text(&self) -> String {
        match &self.cause {
            Some(cause) => cause.to_string_text(),
            None => self.to_string_text(),
        }
    }

    fn to_string_text(&self) -> String {
        match &self.message {
            Some(message) => format!("{}: {message}", self.class),
            None => self.class.clone(),
        }
    }
}

fn java_exception(e: &std::io::Error) -> JavaError {
    let text = e.to_string();
    let reason = text.split(" (os error").next().unwrap_or(&text).to_string();
    let class = match e.kind() {
        std::io::ErrorKind::NotFound => "java.nio.file.NoSuchFileException",
        std::io::ErrorKind::PermissionDenied => "java.nio.file.AccessDeniedException",
        std::io::ErrorKind::AlreadyExists => "java.nio.file.FileAlreadyExistsException",
        std::io::ErrorKind::IsADirectory => "java.nio.file.FileSystemException",
        _ => "java.io.IOException",
    };
    JavaError::new(class, Some(reason))
}

/// Whether Java would catch this as an `IOException` (and roll the mutation back).
fn is_io_error(error: &JavaError) -> bool {
    error.class.starts_with("java.io.") || error.class.starts_with("java.nio.file.")
}

/// A path as Java prints it: OS-native separators, backslashes on Windows.
fn win_path(path: &Path) -> String {
    let shown = path.display().to_string();
    if cfg!(windows) {
        shown.replace('/', "\\")
    } else {
        shown
    }
}

/// A failing path operation: on Windows the message is the path alone, on Unix it gains
/// ": <reason>". `shown` is the file, or "<source> -> <target>" for a move or copy.
fn path_exception(e: &std::io::Error, shown: &str) -> JavaError {
    let error = java_exception(e);
    let message = if cfg!(windows) {
        shown.to_string()
    } else {
        match &error.message {
            Some(reason) => format!("{shown}: {reason}"),
            None => shown.to_string(),
        }
    };
    JavaError::new(&error.class, Some(message))
}

fn path_exception2(e: &std::io::Error, shown: &str) -> JavaError {
    path_exception(e, shown)
}

/// `new String(bytes, UTF_8)`: a malformed sequence becomes one U+FFFD per maximal subpart,
/// as Java's decoder does (Rust's `from_utf8_lossy` follows the same substitution scheme).
fn java_new_string(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Java `String.trim`: strips code units `<= ' '`.
fn java_trim(text: &str) -> &str {
    text.trim_matches(|c: char| (c as u32) <= 0x20)
}

fn arraycopy_message(source_len: i64, source_pos: i64, length: i64, element: &str) -> String {
    format!(
        "arraycopy: last source index {} out of bounds for {element}[{source_len}]",
        source_pos + length
    )
}

/// `String.compareToIgnoreCase`, by UTF-16 code unit.
fn java_compare_ignore_case(a: &str, b: &str) -> std::cmp::Ordering {
    let au: Vec<u16> = a.encode_utf16().collect();
    let bu: Vec<u16> = b.encode_utf16().collect();
    let n = au.len().min(bu.len());
    for i in 0..n {
        let c1 = java_lower(java_upper(au[i]));
        let c2 = java_lower(java_upper(bu[i]));
        if c1 != c2 {
            return c1.cmp(&c2);
        }
    }
    au.len().cmp(&bu.len())
}

/// `Character.toUpperCase(char)`: the simple (1:1) mapping; a multi-char mapping keeps the char.
fn java_upper(c: u16) -> u16 {
    let Some(ch) = char::from_u32(c as u32) else {
        return c;
    };
    let mut mapped = ch.to_uppercase();
    match (mapped.next(), mapped.next()) {
        (Some(one), None) => one as u32 as u16,
        _ => c,
    }
}

fn java_lower(c: u16) -> u16 {
    let Some(ch) = char::from_u32(c as u32) else {
        return c;
    };
    let mut mapped = ch.to_lowercase();
    match (mapped.next(), mapped.next()) {
        (Some(one), None) => one as u32 as u16,
        _ => c,
    }
}

fn read_file_text(path: &Path) -> Result<String, JavaError> {
    let bytes = fs::read(path).map_err(|e| path_exception(&e, &win_path(path)))?;
    match std::str::from_utf8(&bytes) {
        Ok(text) => Ok(text.to_string()),
        Err(e) => {
            let length = e.error_len().unwrap_or(bytes.len() - e.valid_up_to());
            Err(JavaError::new(
                "java.nio.charset.MalformedInputException",
                Some(format!("Input length = {length}")),
            ))
        }
    }
}

// ---------------------------------------------------------------------------------------------
// AES/CBC/PKCS5Padding, Base64 and SHA-256
// ---------------------------------------------------------------------------------------------

fn wrap_decrypt(error: JavaError) -> JavaError {
    JavaError::with_cause(
        "java.lang.RuntimeException",
        Some("Decryption failed".to_string()),
        error,
    )
}

/// `Base64.getDecoder().decode(key)` then `new SecretKeySpec(bytes, "AES")`, as both cipher
/// inits do; an empty key is the spec's `IllegalArgumentException: Empty key`.
fn secret_key(key: &StoreKey, failure: &str) -> Result<Vec<u8>, JavaError> {
    let bytes = key.bytes(failure)?;
    if bytes.is_empty() {
        return Err(JavaError::with_cause(
            "java.lang.RuntimeException",
            Some(failure.to_string()),
            JavaError::new(
                "java.lang.IllegalArgumentException",
                Some("Empty key".to_string()),
            ),
        ));
    }
    Ok(bytes)
}

fn aes_cbc_encrypt(key: &[u8], iv: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, JavaError> {
    let mut buffer = plaintext.to_vec();
    buffer.resize(buffer.len() + 16, 0);
    let length = match key.len() {
        16 => encrypt_with::<Aes128CbcEnc>(key, iv, &mut buffer, plaintext.len())?,
        24 => encrypt_with::<Aes192CbcEnc>(key, iv, &mut buffer, plaintext.len())?,
        32 => encrypt_with::<Aes256CbcEnc>(key, iv, &mut buffer, plaintext.len())?,
        _ => {
            return Err(JavaError::new(
                "java.lang.RuntimeException",
                Some("Encryption failed".to_string()),
            ));
        }
    };
    buffer.truncate(length);
    Ok(buffer)
}

fn encrypt_with<C>(
    key: &[u8],
    iv: &[u8],
    buffer: &mut [u8],
    length: usize,
) -> Result<usize, JavaError>
where
    C: KeyIvInit + BlockEncryptMut,
{
    let encryptor = C::new_from_slices(key, iv).map_err(|_| {
        JavaError::new(
            "java.lang.RuntimeException",
            Some("Encryption failed".to_string()),
        )
    })?;
    Ok(encryptor
        .encrypt_padded_mut::<Pkcs7>(buffer, length)
        .map_err(|_| {
            JavaError::new(
                "java.lang.RuntimeException",
                Some("Encryption failed".to_string()),
            )
        })?
        .len())
}

fn aes_cbc_decrypt(key: &[u8], iv: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>, JavaError> {
    if key.len() != 16 && key.len() != 24 && key.len() != 32 {
        return Err(JavaError::with_cause(
            "java.lang.RuntimeException",
            Some("Decryption failed".to_string()),
            JavaError::new(
                "java.security.InvalidKeyException",
                Some(format!("Invalid AES key length: {} bytes", key.len())),
            ),
        ));
    }
    if ciphertext.is_empty() {
        // CipherCore.finalNoPadding answers an empty buffer with an empty result.
        return Ok(Vec::new());
    }
    if !ciphertext.len().is_multiple_of(16) {
        return Err(JavaError::with_cause(
            "java.lang.RuntimeException",
            Some("Decryption failed".to_string()),
            JavaError::new(
                "javax.crypto.IllegalBlockSizeException",
                Some(
                    "Input length must be multiple of 16 when decrypting with padded cipher"
                        .to_string(),
                ),
            ),
        ));
    }
    let mut buffer = ciphertext.to_vec();
    let plain = match key.len() {
        16 => decrypt_with::<Aes128CbcDec>(key, iv, &mut buffer)?,
        24 => decrypt_with::<Aes192CbcDec>(key, iv, &mut buffer)?,
        _ => decrypt_with::<Aes256CbcDec>(key, iv, &mut buffer)?,
    };
    Ok(plain)
}

fn decrypt_with<C>(key: &[u8], iv: &[u8], buffer: &mut [u8]) -> Result<Vec<u8>, JavaError>
where
    C: KeyIvInit + BlockDecryptMut,
{
    let decryptor = C::new_from_slices(key, iv).map_err(|_| {
        JavaError::new(
            "java.lang.RuntimeException",
            Some("Decryption failed".to_string()),
        )
    })?;
    match decryptor.decrypt_padded_mut::<Pkcs7>(buffer) {
        Ok(plain) => Ok(plain.to_vec()),
        Err(_) => Err(JavaError::with_cause(
            "java.lang.RuntimeException",
            Some("Decryption failed".to_string()),
            JavaError::new(
                "javax.crypto.BadPaddingException",
                Some("Given final block not properly padded. Such issues can arise if a bad key is used during decryption.".to_string()),
            ),
        )),
    }
}

const BASE64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(data: &[u8]) -> String {
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(BASE64[(n >> 18) as usize & 63] as char);
        out.push(BASE64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            BASE64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            BASE64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// `Base64.getDecoder().decode` with JDK 11's messages, mirroring `decode0` branch for branch.
fn base64_decode(text: &str) -> Result<Vec<u8>, JavaError> {
    // Java encodes the string as ISO-8859-1: a char above U+00FF becomes '?'.
    let src: Vec<u8> = text
        .chars()
        .map(|c| if (c as u32) <= 0xFF { c as u8 } else { b'?' })
        .collect();
    let sl = src.len();
    if sl == 0 {
        return Ok(Vec::new());
    }
    if sl < 2 {
        return Err(JavaError::new(
            "java.lang.IllegalArgumentException",
            Some("Input byte[] should at least have 2 bytes for base64 bytes".to_string()),
        ));
    }
    let illegal = |byte: u8| {
        // Integer.toString(signedByte, 16): a negative byte prints with a minus sign.
        let signed = byte as i8;
        let shown = if signed < 0 {
            format!("-{:x}", -(signed as i32))
        } else {
            format!("{signed:x}")
        };
        JavaError::new(
            "java.lang.IllegalArgumentException",
            Some(format!("Illegal base64 character {shown}")),
        )
    };
    let mut sp = 0usize;
    let mut out = Vec::new();
    let mut bits: i32 = 0;
    let mut shiftto = 18i32;
    while sp < sl {
        let b = base64_value(src[sp]);
        sp += 1;
        if b < 0 {
            if b == -2 {
                if (shiftto == 6 && (sp == sl || src.get(sp).copied() != Some(b'=')))
                    || shiftto == 18
                {
                    return Err(JavaError::new(
                        "java.lang.IllegalArgumentException",
                        Some("Input byte array has wrong 4-byte ending unit".to_string()),
                    ));
                }
                if shiftto == 6 {
                    sp += 1;
                }
                break;
            }
            return Err(illegal(src[sp - 1]));
        }
        bits |= b << shiftto;
        shiftto -= 6;
        if shiftto < 0 {
            out.push((bits >> 16) as u8);
            out.push((bits >> 8) as u8);
            out.push(bits as u8);
            shiftto = 18;
            bits = 0;
        }
    }
    if shiftto == 6 {
        out.push((bits >> 16) as u8);
    } else if shiftto == 0 {
        out.push((bits >> 16) as u8);
        out.push((bits >> 8) as u8);
    } else if shiftto == 12 {
        return Err(JavaError::new(
            "java.lang.IllegalArgumentException",
            Some("Last unit does not have enough valid bits".to_string()),
        ));
    }
    if sp < sl {
        return Err(JavaError::new(
            "java.lang.IllegalArgumentException",
            Some(format!(
                "Input byte array has incorrect ending byte at {sp}"
            )),
        ));
    }
    Ok(out)
}

fn base64_value(byte: u8) -> i32 {
    match byte {
        b'A'..=b'Z' => (byte - b'A') as i32,
        b'a'..=b'z' => (byte - b'a' + 26) as i32,
        b'0'..=b'9' => (byte - b'0' + 52) as i32,
        b'+' => 62,
        b'/' => 63,
        b'=' => -2,
        _ => -1,
    }
}

// ---------------------------------------------------------------------------------------------
// Gson: the JsonValue tree, its parser and its writer
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<JsonValue>),
    Object(JsonObject),
    /// A pre-rendered JSON fragment.
    Raw(String),
}

impl JsonValue {
    fn is_null(&self) -> bool {
        matches!(self, JsonValue::Null)
    }

    fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            JsonValue::Array(items) => Some(items),
            _ => None,
        }
    }

    fn as_bool(&self) -> bool {
        match self {
            JsonValue::Bool(value) => *value,
            _ => false,
        }
    }

    /// `JsonPrimitive.getAsString`, with Gson's number formatting for numbers.
    fn as_string_lossy(&self) -> String {
        match self {
            JsonValue::String(text) => text.clone(),
            JsonValue::Bool(value) => value.to_string(),
            JsonValue::Number(text) => text.clone(),
            JsonValue::Object(_) | JsonValue::Array(_) => format!("{}", self),
            JsonValue::Null | JsonValue::Raw(_) => "null".to_string(),
        }
    }

    /// `JsonElement.getAsInt` for a primitive.
    fn get_as_int(&self) -> Result<i64, JavaError> {
        let nfe = |text: &str| {
            JavaError::new(
                "java.lang.NumberFormatException",
                Some(format!("For input string: \"{text}\"")),
            )
        };
        match self {
            // LazilyParsedNumber.intValue: BigDecimal semantics, wrapping into 32 bits.
            JsonValue::Number(text) => Ok(i64::from(big_decimal_int_value(text))),
            JsonValue::String(text) => parse_java_int(text).ok_or_else(|| nfe(text)),
            JsonValue::Bool(value) => Err(nfe(&value.to_string())),
            _ => Err(JavaError::new(
                "java.lang.UnsupportedOperationException",
                Some(format!("Json{}", self_kind(self))),
            )),
        }
    }
}

/// `Integer.parseInt`: an optional sign, digits only, 32-bit range.
fn parse_java_int(text: &str) -> Option<i64> {
    let sign = text.starts_with('-');
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let magnitude: i64 = digits.parse().ok()?;
    let value = if sign { -magnitude } else { magnitude };
    (value >= i32::MIN as i64 && value <= i32::MAX as i64).then_some(value)
}

/// `BigDecimal.intValue`: the integer part, truncated toward zero, wrapped into 32 bits.
fn big_decimal_int_value(text: &str) -> i32 {
    let (negative, digits, exponent) = decimal_parts(text);
    // Drop the fractional digits first (BigDecimal truncates toward zero), then wrap.
    let keep = if exponent >= 0 {
        digits.len()
    } else {
        digits.len().saturating_sub((-exponent) as usize)
    };
    let mut value: u32 = 0;
    for digit in &digits[..keep] {
        value = value.wrapping_mul(10).wrapping_add(*digit as u32);
    }
    if exponent > 0 {
        for _ in 0..exponent.min(32) {
            value = value.wrapping_mul(10);
        }
    }
    let value = value as i32;
    if negative {
        value.wrapping_neg()
    } else {
        value
    }
}

/// Splits a decimal literal into (sign, digits, power-of-ten shift applied to the digit run).
fn decimal_parts(text: &str) -> (bool, Vec<u8>, i64) {
    let bytes = text.as_bytes();
    let mut i = 0;
    let negative = i < bytes.len() && bytes[i] == b'-';
    if i < bytes.len() && (bytes[i] == b'-' || bytes[i] == b'+') {
        i += 1;
    }
    let mut digits = Vec::new();
    let mut fraction: i64 = 0;
    let mut seen_dot = false;
    while i < bytes.len() {
        match bytes[i] {
            b'.' => seen_dot = true,
            b'0'..=b'9' => {
                digits.push(bytes[i] - b'0');
                if seen_dot {
                    fraction += 1;
                }
            }
            _ => break,
        }
        i += 1;
    }
    let mut exponent = -fraction;
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        exponent += text[i + 1..].parse::<i64>().unwrap_or(0);
    }
    (negative, digits, exponent)
}

fn self_kind(value: &JsonValue) -> &'static str {
    match value {
        JsonValue::Null => "Null",
        JsonValue::Bool(_) => "Primitive",
        JsonValue::Number(_) => "Primitive",
        JsonValue::String(_) => "Primitive",
        JsonValue::Array(_) => "Array",
        JsonValue::Object(_) => "Object",
        JsonValue::Raw(_) => "Raw",
    }
}

impl std::fmt::Display for JsonValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", gson_write(self))
    }
}

type JsonObject = LinkedHashMap<String, JsonValue>;

fn as_object(value: &JsonValue) -> Result<&JsonObject, JavaError> {
    match value {
        JsonValue::Object(object) => Ok(object),
        _ => Err(JavaError::new(
            "java.lang.IllegalStateException",
            Some(format!("Not a JSON Object: {}", gson_write(value))),
        )),
    }
}

/// `JsonParser.parse` on a string: empty or blank text is `JsonNull`.
fn gson_parse(text: &str) -> Result<JsonValue, JavaError> {
    let mut parser = Parser::new(text);
    parser.next_non_whitespace()?;
    if parser.index >= parser.units.len() {
        return Ok(JsonValue::Null);
    }
    let value = parser.value()?;
    if value.is_null() {
        // JsonParser returns the null without checking for trailing tokens.
        return Ok(value);
    }
    while parser.peek().map(Parser::is_space).unwrap_or(false) {
        parser.index += 1;
    }
    if parser.index < parser.units.len() {
        parser.index += 1;
        return Err(parser.malformed());
    }
    Ok(value)
}

struct Parser {
    units: Vec<u16>,
    index: usize,
    /// The open containers: `.field` for an object member, `[n]` for an array element.
    path: Vec<String>,
}

impl Parser {
    fn new(text: &str) -> Parser {
        Parser {
            units: text.encode_utf16().collect(),
            index: 0,
            path: Vec::new(),
        }
    }

    fn peek(&self) -> Option<u16> {
        self.units.get(self.index).copied()
    }

    fn position(&self) -> (usize, usize) {
        let mut line = 1;
        let mut line_start = 0;
        for (i, unit) in self.units[..self.index.min(self.units.len())]
            .iter()
            .enumerate()
        {
            if *unit == 10 {
                line += 1;
                line_start = i + 1;
            }
        }
        (line, self.index - line_start + 1)
    }

    fn is_space(unit: u16) -> bool {
        matches!(unit, 32 | 9 | 10 | 13)
    }

    fn next_non_whitespace(&mut self) -> Result<(), JavaError> {
        loop {
            match self.peek() {
                Some(unit) if Self::is_space(unit) => self.index += 1,
                Some(47) => match self.units.get(self.index + 1).copied() {
                    Some(47) => {
                        self.index += 2;
                        while let Some(u) = self.peek() {
                            if u == 10 {
                                break;
                            }
                            self.index += 1;
                        }
                    }
                    Some(42) => {
                        self.index += 2;
                        let mut closed = false;
                        while let Some(u) = self.peek() {
                            self.index += 1;
                            if u == 42 && self.peek() == Some(47) {
                                self.index += 1;
                                closed = true;
                                break;
                            }
                        }
                        if !closed {
                            self.index -= 1;
                            return Err(self.malformed_detail("Unterminated comment"));
                        }
                    }
                    _ => return Ok(()),
                },
                Some(35) => {
                    while let Some(u) = self.peek() {
                        if u == 10 {
                            break;
                        }
                        self.index += 1;
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn path_string(&self) -> String {
        let mut out = String::from("$");
        for segment in &self.path {
            out.push_str(segment);
        }
        out
    }

    fn malformed(&self) -> JavaError {
        self.malformed_detail("Use JsonReader.setLenient(true) to accept malformed JSON")
    }

    fn malformed_detail(&self, detail: &str) -> JavaError {
        let (line, column) = self.position();
        let inner = JavaError::new(
            "com.google.gson.stream.MalformedJsonException",
            Some(format!(
                "{detail} at line {line} column {column} path {}",
                self.path_string()
            )),
        );
        JavaError::with_cause(
            "com.google.gson.JsonSyntaxException",
            Some(inner.to_string_text()),
            inner,
        )
    }

    fn eof(&self) -> JavaError {
        let (line, column) = self.position();
        let inner = JavaError::new(
            "java.io.EOFException",
            Some(format!(
                "End of input at line {line} column {column} path {}",
                self.path_string()
            )),
        );
        JavaError::with_cause(
            "com.google.gson.JsonSyntaxException",
            Some(inner.to_string_text()),
            inner,
        )
    }

    fn value(&mut self) -> Result<JsonValue, JavaError> {
        let unit = match self.peek() {
            Some(unit) => unit,
            None => return Err(self.eof()),
        };
        match unit {
            123 => self.object(),
            91 => self.array(),
            c if c == 34 || c == 39 => self.string(unit).map(JsonValue::String),
            c if c == 45 || (48..=57).contains(&c) => match self.scan_number() {
                Some(raw) => Ok(JsonValue::Number(raw)),
                None => self.literal(),
            },
            _ => self.literal(),
        }
    }

    /// Gson's number scan: Some(raw) only for a well-formed number ending at a delimiter.
    fn scan_number(&mut self) -> Option<String> {
        let start = self.index;
        let mut i = start;
        let at = |i: usize| self.units.get(i).copied();
        if at(i) == Some(45) {
            i += 1;
        }
        let digits_start = i;
        while at(i).map(|u| (48..=57).contains(&u)).unwrap_or(false) {
            i += 1;
        }
        if i == digits_start {
            return None;
        }
        if at(digits_start) == Some(48) && i - digits_start > 1 {
            return None;
        }
        if at(i) == Some(46) {
            i += 1;
            let frac_start = i;
            while at(i).map(|u| (48..=57).contains(&u)).unwrap_or(false) {
                i += 1;
            }
            if i == frac_start {
                return None;
            }
        }
        if matches!(at(i), Some(101) | Some(69)) {
            i += 1;
            if matches!(at(i), Some(43) | Some(45)) {
                i += 1;
            }
            let exp_start = i;
            while at(i).map(|u| (48..=57).contains(&u)).unwrap_or(false) {
                i += 1;
            }
            if i == exp_start {
                return None;
            }
        }
        if let Some(u) = at(i)
            && !Self::is_space(u)
            && !matches!(u, 44 | 93 | 125 | 58 | 61 | 59 | 62 | 47 | 35)
        {
            return None;
        }
        self.index = i;
        Some(String::from_utf16_lossy(&self.units[start..i]))
    }

    fn is_literal_stop(unit: u16) -> bool {
        Self::is_space(unit)
            || matches!(
                unit,
                44 | 91 | 93 | 123 | 125 | 58 | 61 | 59 | 92 | 12 | 47 | 35
            )
    }

    fn literal(&mut self) -> Result<JsonValue, JavaError> {
        let start = self.index;
        while let Some(unit) = self.peek() {
            if Self::is_literal_stop(unit) {
                break;
            }
            self.index += 1;
        }
        if self.index == start {
            return Err(self.malformed_detail("Expected value"));
        }
        let text = String::from_utf16_lossy(&self.units[start..self.index]);
        if text.eq_ignore_ascii_case("true") {
            Ok(JsonValue::Bool(true))
        } else if text.eq_ignore_ascii_case("false") {
            Ok(JsonValue::Bool(false))
        } else if text.eq_ignore_ascii_case("null") {
            Ok(JsonValue::Null)
        } else {
            Ok(JsonValue::String(text))
        }
    }

    fn object(&mut self) -> Result<JsonValue, JavaError> {
        self.index += 1;
        let mut object = JsonObject::new();
        self.next_non_whitespace()?;
        if self.peek() == Some(125) {
            self.index += 1;
            return Ok(JsonValue::Object(object));
        }
        let mut last_name: Option<String> = None;
        loop {
            self.next_non_whitespace()?;
            match self.peek() {
                Some(125) => {
                    if let Some(name) = &last_name {
                        self.path.push(format!(".{name}"));
                    }
                    self.index += 1;
                    return Err(self.malformed_detail("Expected name"));
                }
                Some(44) => return Err(self.malformed_detail("Expected name")),
                Some(quote) if quote == 34 || quote == 39 => {}
                Some(_) => {}
                None => {
                    if let Some(name) = &last_name {
                        self.path.push(format!(".{name}"));
                    }
                    return Err(self.eof());
                }
            }
            let name = match self.peek() {
                Some(quote) if quote == 34 || quote == 39 => self.string(quote)?,
                _ => {
                    let start = self.index;
                    while let Some(unit) = self.peek() {
                        if Self::is_literal_stop(unit) {
                            break;
                        }
                        self.index += 1;
                    }
                    if self.index == start {
                        return Err(self.malformed_detail("Expected name"));
                    }
                    String::from_utf16_lossy(&self.units[start..self.index])
                }
            };
            self.path.push(format!(".{name}"));
            self.next_non_whitespace()?;
            match self.peek() {
                Some(58) => self.index += 1,
                Some(61) => {
                    self.index += 1;
                    if self.peek() == Some(62) {
                        self.index += 1;
                    }
                }
                _ => return Err(self.malformed_detail("Expected ':'")),
            }
            self.next_non_whitespace()?;
            let value = self.value()?;
            self.path.pop();
            last_name = Some(name.clone());
            object.insert(name, value);
            self.next_non_whitespace()?;
            match self.peek() {
                Some(unit) if unit == 44 || unit == 59 => self.index += 1,
                Some(125) => {
                    self.index += 1;
                    return Ok(JsonValue::Object(object));
                }
                None => return Err(self.eof()),
                _ => return Err(self.malformed()),
            }
        }
    }

    fn array(&mut self) -> Result<JsonValue, JavaError> {
        self.index += 1;
        let mut items = Vec::new();
        self.next_non_whitespace()?;
        if self.peek() == Some(93) {
            self.index += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            self.next_non_whitespace()?;
            self.path.push(format!("[{}]", items.len()));
            // An elided element (a comma or the closing bracket where a value belongs) is null.
            let item = if matches!(self.peek(), Some(44) | Some(93)) {
                Ok(JsonValue::Null)
            } else {
                self.value()
            };
            self.path.pop();
            items.push(item?);
            self.next_non_whitespace()?;
            match self.peek() {
                Some(unit) if unit == 44 || unit == 59 => self.index += 1,
                Some(93) => {
                    self.index += 1;
                    return Ok(JsonValue::Array(items));
                }
                None => return Err(self.eof()),
                _ => return Err(self.malformed()),
            }
        }
    }

    fn string(&mut self, quote: u16) -> Result<String, JavaError> {
        self.index += 1;
        let mut out: Vec<u16> = Vec::new();
        loop {
            let unit = match self.peek() {
                Some(unit) => unit,
                None => return Err(self.malformed_detail("Unterminated string")),
            };
            self.index += 1;
            if unit == quote {
                return Ok(String::from_utf16_lossy(&out));
            }
            if unit == 92 {
                let next = match self.peek() {
                    Some(next) => next,
                    None => return Err(self.malformed_detail("Unterminated escape sequence")),
                };
                self.index += 1;
                match next {
                    117 => {
                        if self.units.len() - self.index < 4 {
                            return Err(self.malformed_detail("Unterminated escape sequence"));
                        }
                        let mut hex: Vec<u16> = Vec::new();
                        for _ in 0..4 {
                            let digit = match self.peek() {
                                Some(digit) => digit,
                                None => {
                                    return Err(
                                        self.malformed_detail("Unterminated escape sequence")
                                    );
                                }
                            };
                            self.index += 1;
                            hex.push(digit);
                        }
                        let mut code: u32 = 0;
                        for digit in &hex {
                            let value =
                                char::from_u32(*digit as u32).and_then(|ch| ch.to_digit(16));
                            match value {
                                Some(value) => code = code * 16 + value,
                                None => {
                                    let mut text = String::from("\\u");
                                    text.push_str(&String::from_utf16_lossy(&hex));
                                    let cause = JavaError::new(
                                        "java.lang.NumberFormatException",
                                        Some(text),
                                    );
                                    return Err(JavaError::with_cause(
                                        "com.google.gson.JsonSyntaxException",
                                        Some(cause.to_string_text()),
                                        cause,
                                    ));
                                }
                            }
                        }
                        out.push(code as u16);
                    }
                    116 => out.push(0x09),
                    98 => out.push(0x08),
                    110 => out.push(0x0a),
                    114 => out.push(0x0d),
                    102 => out.push(0x0c),
                    c if c == 34 || c == 39 || c == 92 || c == 47 || c == 10 => out.push(next),
                    _ => return Err(self.malformed_detail("Invalid escape sequence")),
                }
            } else {
                out.push(unit);
            }
        }
    }
}

fn gson_write(value: &JsonValue) -> String {
    let mut out = String::new();
    write_value(&mut out, value);
    out
}

fn write_value(out: &mut String, value: &JsonValue) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(true) => out.push_str("true"),
        JsonValue::Bool(false) => out.push_str("false"),
        JsonValue::Number(text) => out.push_str(text),
        JsonValue::String(text) => {
            out.push('"');
            out.push_str(&gson_escape(text));
            out.push('"');
        }
        JsonValue::Array(items) => {
            out.push('[');
            for (n, item) in items.iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                write_value(out, item);
            }
            out.push(']');
        }
        JsonValue::Object(object) => {
            out.push('{');
            for (n, (key, item)) in object.iter().enumerate() {
                if n > 0 {
                    out.push(',');
                }
                out.push('"');
                out.push_str(&gson_escape(key));
                out.push_str("\":");
                write_value(out, item);
            }
            out.push('}');
        }
        JsonValue::Raw(text) => out.push_str(text),
    }
}

fn gson_write_object(object: &JsonObject) -> String {
    let mut out = String::new();
    write_value(&mut out, &JsonValue::Object(object.clone()));
    out
}

/// `JsonWriter.string`: quotes `"`, `\`, control characters (and the HTML-unsafe set Gson escapes
/// by default), keeps everything else.
fn gson_escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{c}' => out.push_str("\\f"),
            '<' | '>' | '&' | '=' | '\'' => out.push_str(&format!("\\u{:04x}", c as u32)),
            '\u{2028}' | '\u{2029}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn gson_to_json_string(text: &str) -> String {
    let mut out = String::from("\"");
    out.push_str(&gson_escape(text));
    out.push('"');
    out
}

fn push_field(out: &mut String, first: &mut bool, name: &str, value: Option<&str>) {
    if let Some(value) = value {
        if !*first {
            out.push(',');
        }
        *first = false;
        out.push_str(&format!("\"{name}\":\"{}\"", gson_escape(value)));
    }
}

fn gson_write_profile(profile: &Profile) -> String {
    let mut out = String::from("{");
    let mut first = true;
    push_field(
        &mut out,
        &mut first,
        "identifier",
        profile.identifier.as_deref(),
    );
    if !first {
        out.push(',');
    }
    out.push_str(&format!("\"isJagexAccount\":{}", profile.is_jagex_account));
    first = false;
    push_field(
        &mut out,
        &mut first,
        "username",
        profile.username.as_deref(),
    );
    push_field(
        &mut out,
        &mut first,
        "password",
        profile.password.as_deref(),
    );
    push_field(
        &mut out,
        &mut first,
        "characterName",
        profile.character_name.as_deref(),
    );
    push_field(
        &mut out,
        &mut first,
        "sessionId",
        profile.session_id.as_deref(),
    );
    push_field(
        &mut out,
        &mut first,
        "characterId",
        profile.character_id.as_deref(),
    );
    push_field(&mut out, &mut first, "bankPin", profile.bank_pin.as_deref());
    out.push('}');
    out
}

fn gson_write_legacy(profiles: &[Profile]) -> String {
    let mut out = String::from("[");
    for (n, profile) in profiles.iter().enumerate() {
        if n > 0 {
            out.push(',');
        }
        out.push_str(&gson_write_profile(profile));
    }
    out.push(']');
    out
}

fn gson_write_character(character: &Character) -> String {
    let mut out = String::from("{");
    let mut first = true;
    push_field(
        &mut out,
        &mut first,
        "accountId",
        character.account_id.as_deref(),
    );
    push_field(
        &mut out,
        &mut first,
        "displayName",
        character.display_name.as_deref(),
    );
    push_field(
        &mut out,
        &mut first,
        "bankPin",
        character.bank_pin.as_deref(),
    );
    out.push('}');
    out
}

fn gson_write_account(account: &Account) -> String {
    let mut out = String::from("{");
    let mut first = true;
    push_field(&mut out, &mut first, "label", account.label.as_deref());
    push_field(
        &mut out,
        &mut first,
        "sessionId",
        account.session_id.as_deref(),
    );
    if let Some(list) = &account.characters {
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str("\"characters\":[");
        for (n, slot) in list.iter().flatten().enumerate() {
            if n > 0 {
                out.push(',');
            }
            out.push_str(&gson_write_character(slot));
        }
        out.push(']');
    }
    push_field(
        &mut out,
        &mut first,
        "selectedCharacterId",
        account.selected_character_id.as_deref(),
    );
    out.push('}');
    out
}

fn gson_write_jagex(accounts: &[Account]) -> String {
    let mut out = String::from("[");
    for (n, account) in accounts.iter().enumerate() {
        if n > 0 {
            out.push(',');
        }
        out.push_str(&gson_write_account(account));
    }
    out.push(']');
    out
}

fn gson_write_strings(items: &[String]) -> String {
    json_string_array(items)
}

/// Gson's output for a list of strings.
fn json_string_array(items: &[String]) -> String {
    let mut out = String::from("[");
    for (n, item) in items.iter().enumerate() {
        if n > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(&gson_escape(item));
        out.push('"');
    }
    out.push(']');
    out
}

// ---------------------------------------------------------------------------------------------
// Gson binding of the data classes
// ---------------------------------------------------------------------------------------------

/// Gson's string adapter over a JSON primitive: numbers keep their raw text.
fn primitive_string(value: &JsonValue) -> Option<String> {
    match value {
        JsonValue::String(text) | JsonValue::Number(text) => Some(text.clone()),
        JsonValue::Bool(value) => Some(value.to_string()),
        _ => None,
    }
}

/// A string field as Gson builds the object: an omitted field keeps its "" initializer,
/// an explicit null stays null.
fn read_field_text(value: Option<&JsonValue>, path: &str) -> Result<Option<String>, JavaError> {
    match value {
        None => Ok(Some(String::new())),
        Some(JsonValue::Null) => Ok(None),
        Some(other) => match primitive_string(other) {
            Some(text) => Ok(Some(text)),
            None => Err(bind_error("STRING", other, path)),
        },
    }
}

/// A nullable string field (the character's display name): omitted and null are both null.
fn read_field_nullable(value: Option<&JsonValue>, path: &str) -> Result<Option<String>, JavaError> {
    match value {
        None | Some(JsonValue::Null) => Ok(None),
        Some(other) => match primitive_string(other) {
            Some(text) => Ok(Some(text)),
            None => Err(bind_error("STRING", other, path)),
        },
    }
}

fn read_field_bool(value: Option<&JsonValue>, path: &str) -> Result<bool, JavaError> {
    match value {
        None | Some(JsonValue::Null) => Ok(false),
        Some(JsonValue::Bool(value)) => Ok(*value),
        Some(JsonValue::String(text)) => Ok(text.eq_ignore_ascii_case("true")),
        Some(other) => Err(bind_error("BOOLEAN", other, path)),
    }
}

fn bind_kind_name(value: &JsonValue) -> &'static str {
    match value {
        JsonValue::Object(_) => "BEGIN_OBJECT",
        JsonValue::Array(_) => "BEGIN_ARRAY",
        JsonValue::String(_) => "STRING",
        JsonValue::Number(_) => "NUMBER",
        JsonValue::Bool(_) => "BOOLEAN",
        JsonValue::Null => "NULL",
        JsonValue::Raw(_) => "NULL",
    }
}

fn bind_error(expected: &str, actual: &JsonValue, path: &str) -> JavaError {
    let inner = JavaError::new(
        "java.lang.IllegalStateException",
        Some(format!(
            "Expected {expected} but was {} at path {path}",
            bind_kind_name(actual)
        )),
    );
    JavaError::with_cause(
        "com.google.gson.JsonSyntaxException",
        Some(inner.to_string_text()),
        inner,
    )
}

fn read_profile_raw(value: Option<&JsonValue>, base: &str) -> Result<Option<Profile>, JavaError> {
    let object = match value {
        None | Some(JsonValue::Null) => return Ok(None),
        Some(JsonValue::Object(object)) => object,
        Some(other) => return Err(bind_error("BEGIN_OBJECT", other, base)),
    };
    let path = |name: &str| format!("{base}.{name}");
    Ok(Some(Profile {
        identifier: read_field_text(object.get("identifier"), &path("identifier"))?,
        is_jagex_account: read_field_bool(object.get("isJagexAccount"), &path("isJagexAccount"))?,
        username: read_field_text(object.get("username"), &path("username"))?,
        password: read_field_text(object.get("password"), &path("password"))?,
        character_name: read_field_text(object.get("characterName"), &path("characterName"))?,
        session_id: read_field_text(object.get("sessionId"), &path("sessionId"))?,
        character_id: read_field_text(object.get("characterId"), &path("characterId"))?,
        bank_pin: read_field_text(object.get("bankPin"), &path("bankPin"))?,
    }))
}

fn read_profile(value: Option<&JsonValue>, base: &str) -> Result<Profile, JavaError> {
    Ok(read_profile_raw(value, base)?.unwrap_or_default())
}

fn read_character(value: &JsonValue, path: &str) -> Result<Option<Character>, JavaError> {
    let object = match value {
        JsonValue::Null => return Ok(None),
        JsonValue::Object(object) => object,
        other => return Err(bind_error("BEGIN_OBJECT", other, path)),
    };
    Ok(Some(Character {
        account_id: read_field_text(object.get("accountId"), &format!("{path}.accountId"))?,
        display_name: read_field_nullable(
            object.get("displayName"),
            &format!("{path}.displayName"),
        )?,
        bank_pin: read_field_text(object.get("bankPin"), &format!("{path}.bankPin"))?,
    }))
}

fn read_account_raw(value: Option<&JsonValue>, base: &str) -> Result<Option<Account>, JavaError> {
    let object = match value {
        None | Some(JsonValue::Null) => return Ok(None),
        Some(JsonValue::Object(object)) => object,
        Some(other) => return Err(bind_error("BEGIN_OBJECT", other, base)),
    };
    let mut account = Account {
        label: read_field_text(object.get("label"), &format!("{base}.label"))?,
        session_id: read_field_text(object.get("sessionId"), &format!("{base}.sessionId"))?,
        characters: Some(Vec::new()),
        selected_character_id: read_field_text(
            object.get("selectedCharacterId"),
            &format!("{base}.selectedCharacterId"),
        )?,
    };
    // An omitted characters field keeps its empty-list initializer; an explicit null stays null.
    match object.get("characters") {
        None => {}
        Some(JsonValue::Null) => account.characters = None,
        Some(JsonValue::Array(items)) => {
            let mut list = Vec::with_capacity(items.len());
            for (n, item) in items.iter().enumerate() {
                list.push(read_character(item, &format!("{base}.characters[{n}]"))?);
            }
            account.characters = Some(list);
        }
        Some(other) => {
            return Err(bind_error(
                "BEGIN_ARRAY",
                other,
                &format!("{base}.characters"),
            ));
        }
    }
    Ok(Some(account))
}

fn read_account(value: Option<&JsonValue>, base: &str) -> Result<Account, JavaError> {
    Ok(read_account_raw(value, base)?.unwrap_or_default())
}

fn read_account_list(root: &JsonValue) -> Result<Option<Vec<Option<Account>>>, JavaError> {
    match root {
        JsonValue::Null => Ok(None),
        JsonValue::Array(items) => {
            let mut out: Vec<Option<Account>> = Vec::new();
            for (n, item) in items.iter().enumerate() {
                if item.is_null() {
                    continue;
                }
                out.push(Some(read_account(Some(item), &format!("$[{n}]"))?));
            }
            Ok(Some(out))
        }
        other => Err(bind_error("BEGIN_ARRAY", other, "$")),
    }
}

fn read_profile_list(root: &JsonValue) -> Result<Option<Vec<Option<Profile>>>, JavaError> {
    match root {
        JsonValue::Null => Ok(None),
        JsonValue::Array(items) => {
            let mut out = Vec::new();
            for (n, item) in items.iter().enumerate() {
                out.push(if item.is_null() {
                    None
                } else {
                    Some(read_profile(Some(item), &format!("$[{n}]"))?)
                });
            }
            Ok(Some(out))
        }
        other => Err(bind_error("BEGIN_ARRAY", other, "$")),
    }
}

fn bind_profile_list(root: &JsonValue) -> Result<Vec<Option<Profile>>, JavaError> {
    Ok(read_profile_list(root)?.unwrap_or_default())
}

fn bind_account_list(root: &JsonValue) -> Result<Vec<Option<Account>>, JavaError> {
    Ok(read_account_list(root)?.unwrap_or_default())
}

fn bind_profiles_json(root: &[JsonValue]) -> Result<Vec<Option<Profile>>, JavaError> {
    let mut out = Vec::new();
    for (n, item) in root.iter().enumerate() {
        out.push(read_profile_raw(Some(item), &format!("$[{n}]"))?);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips_and_reports_jdk_messages() {
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("").unwrap(), Vec::<u8>::new());
        assert!(
            base64_decode("not base64!!")
                .unwrap_err()
                .message
                .unwrap()
                .contains("Illegal base64 character")
        );
        assert_eq!(base64_decode("aGVsbG8").unwrap(), b"hello");
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(
            base64_decode("aGVsb").unwrap_err().message.unwrap(),
            "Last unit does not have enough valid bits"
        );
    }

    #[test]
    fn gson_parses_and_writes() {
        assert_eq!(
            gson_parse("{}").unwrap(),
            JsonValue::Object(JsonObject::new())
        );
        assert_eq!(gson_parse("").unwrap(), JsonValue::Null);
        assert_eq!(
            gson_write(&gson_parse("[1,true,null,\"x\"]").unwrap()),
            "[1,true,null,\"x\"]"
        );
        assert!(gson_parse("{\"version\":2,").is_err());
        assert!(matches!(
            gson_parse("trailing.").unwrap(),
            JsonValue::String(_)
        ));
    }

    #[test]
    fn gson_escapes_html_characters() {
        assert_eq!(
            gson_escape("a<b>&='\u{2028}"),
            "a\\u003cb\\u003e\\u0026\\u003d\\u0027\\u2028"
        );
    }

    #[test]
    fn aes_pkcs5_round_trip() {
        let key = [7u8; 16];
        let iv = [3u8; 16];
        let cipher = aes_cbc_encrypt(&key, &iv, b"hello world").unwrap();
        assert_eq!(aes_cbc_decrypt(&key, &iv, &cipher).unwrap(), b"hello world");
    }
    #[test]
    fn saved_ivs_differ_and_bare_paths_throw() {
        let key = StoreKey::Raw(vec![7u8; 16]);
        let mut store = Store::new(PathBuf::from("profiles.db"), key);
        let first = store.encrypt("hello").unwrap();
        let second = store.encrypt("hello").unwrap();
        assert_ne!(first, second);
        let error = store.save().unwrap_err();
        assert_eq!(error.class, "java.lang.NullPointerException");
        assert_eq!(error.message, None);
    }

    #[test]
    fn device_key_derivation_matches_sha256() {
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(
            hex(&key_from_device_id("test-device-id")),
            "7c810ac9d1bed620e66595f9554920ec4590220d405c5a4c2e9e21ccbc858349"
        );
        assert_eq!(
            hex(&key_from_device_id(UNKNOWN_DEVICE_ID)),
            "39406ee751c7da9ba2a097c21727cce29b9a13991ed01cefaed5f07c9cb2a16d"
        );
    }
}
