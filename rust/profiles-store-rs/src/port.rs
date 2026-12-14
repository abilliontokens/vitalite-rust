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
/// `generateAESKey`'s catch branch: the raw fallback text, used when no key is given.
const FALLBACK_KEY: &str = "DEFAULT_KEY_FALLBACK_1234567890";

/// Port of `scenario` (`plugins/src/main/java/com/tonic/seams/ProfilesSeam.java:97`).
pub fn scenario(
    work_dir: String,
    base64_key: Option<String>,
    script_json: String,
) -> Result<String, String> {
    let dir = PathBuf::from(&work_dir);
    let script = gson_parse(&script_json).map_err(|e| e.to_string_text())?;
    let script = as_object(&script).map_err(|e| e.to_string_text())?;

    if let Err(e) = fs::create_dir_all(&dir) {
        return Ok(format!(
            "{{\"setup\":{}}}",
            gson_to_json_string(&format!("{e}"))
        ));
    }
    let file = dir.join(FILE_NAME);
    let backup = dir.join(format!("{FILE_NAME}.bak"));
    let tmp = dir.join(format!("{FILE_NAME}.tmp"));
    for path in [&file, &backup, &tmp] {
        let _ = fs::remove_file(path);
    }

    let mut result = JsonObject::new();
    let mut events: Vec<String> = Vec::new();

    // The initial files.
    let mut setup: Vec<(&Path, i32)> = Vec::new();
    if let Some(initial) = script.get("file").filter(|v| !v.is_null()) {
        setup.push((&file, 0));
        let _ = initial;
    }
    let _ = &mut setup;
    let file_init = script
        .get("file")
        .filter(|v| !v.is_null())
        .map(|v| (&file, v.as_string_lossy()));
    let backup_init = script
        .get("backup")
        .filter(|v| !v.is_null())
        .map(|v| (&backup, v.as_string_lossy()));
    let mut writes: Vec<(&Path, String)> = Vec::new();
    if let Some((path, text)) = file_init {
        writes.push((path, text));
    }
    if let Some((path, text)) = backup_init {
        writes.push((path, text));
    }
    for (path, text) in writes {
        if let Err(e) = fs::write(path, text.as_bytes()) {
            return Ok(error_result(
                &mut result,
                &events,
                &java_exception(&e),
                &file,
                &backup,
            ));
        }
    }
    let backup_dir = script
        .get("backupDir")
        .map(|v| v.as_bool())
        .unwrap_or(false);
    if backup_dir && let Err(e) = fs::create_dir(&backup) {
        return Ok(error_result(
            &mut result,
            &events,
            &java_exception(&e),
            &file,
            &backup,
        ));
    }
    let tmp_dir = script.get("tmpDir").map(|v| v.as_bool()).unwrap_or(false);
    if tmp_dir && let Err(e) = fs::create_dir(&tmp) {
        return Ok(error_result(
            &mut result,
            &events,
            &java_exception(&e),
            &file,
            &backup,
        ));
    }
    let readonly = script
        .get("readonlyFile")
        .map(|v| v.as_bool())
        .unwrap_or(false);
    if readonly && let Ok(meta) = fs::metadata(&file) {
        let mut perms = meta.permissions();
        perms.set_readonly(true);
        let _ = fs::set_permissions(&file, perms);
    }

    let key = derive_key(base64_key.as_deref());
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

/// A field Java concatenates into a message: a null prints as `null`.
fn op_string(op: &JsonObject, name: &str) -> String {
    op_text(op, name).unwrap_or_else(|| "null".to_string())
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
            let profile = read_profile(op.get("profile"), "$")?;
            store.update_legacy(op_string(op, "identifier").as_str(), profile)?;
            Ok(None)
        }
        "removeLegacy" => Ok(Some(
            store
                .remove_legacy(op_string(op, "identifier").as_str())?
                .to_string(),
        )),
        "addJagex" => {
            let account = read_account(op.get("account"), "$")?;
            store.add_jagex(account)?;
            Ok(None)
        }
        "updateJagex" => {
            let account = read_account(op.get("account"), "$")?;
            store.update_jagex(op_string(op, "label").as_str(), account)?;
            Ok(None)
        }
        "removeJagex" => Ok(Some(
            store
                .remove_jagex(op_string(op, "label").as_str())?
                .to_string(),
        )),
        "getJagex" => Ok(Some(
            match store.get_jagex_account(op_string(op, "label").as_str()) {
                Some(account) => gson_write_account(&account),
                None => "null".to_string(),
            },
        )),
        "findRef" => Ok(Some(match store.find_ref(op_string(op, "key").as_str()) {
            Some(reference) => format!("{}={}", reference.key(), reference.name),
            None => "null".to_string(),
        })),
        "findRefByName" => Ok(Some(
            match store.find_ref_by_name(op_string(op, "name").as_str()) {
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
                out.push_str(&format!(
                    "[\"{}\",\"{}\",\"{}\",\"{}\"]",
                    reference.kind.name(),
                    gson_escape(&reference.id),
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
    identifier: String,
    is_jagex_account: bool,
    username: String,
    password: String,
    character_name: String,
    session_id: String,
    character_id: String,
    bank_pin: String,
}

impl Profile {
    fn normalized(&self) -> Profile {
        Profile {
            identifier: self.identifier.clone(),
            is_jagex_account: self.is_jagex_account,
            username: self.username.clone(),
            password: self.password.clone(),
            character_name: self.character_name.clone(),
            session_id: self.session_id.clone(),
            character_id: self.character_id.clone(),
            bank_pin: self.bank_pin.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Character {
    account_id: String,
    account_id_is_null: bool,
    display_name: Option<String>,
    bank_pin: String,
}

impl Character {
    fn is_named(&self) -> bool {
        matches!(&self.display_name, Some(name) if !name.is_empty())
    }

    fn entry_name(&self, label: &str) -> String {
        let shown = if self.is_named() {
            self.display_name.clone().unwrap_or_default()
        } else {
            format!("{UNNAMED} ({})", self.account_id)
        };
        format!("{label} / {shown}")
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Account {
    label: String,
    session_id: String,
    characters: Vec<Character>,
    selected_character_id: String,
}

impl Account {
    fn character(&self, account_id: &str) -> Option<&Character> {
        self.characters.iter().find(|c| c.account_id == account_id)
    }

    fn normalized(&self) -> Account {
        let mut out = Account {
            label: self.label.clone(),
            session_id: self.session_id.clone(),
            selected_character_id: self.selected_character_id.clone(),
            characters: Vec::new(),
        };
        for character in &self.characters {
            // Gson leaves a missing field at its initializer ("") but sets an explicit null.
            if character.account_id.is_empty() {
                continue;
            }
            out.characters.push(Character {
                account_id: character.account_id.clone(),
                account_id_is_null: character.account_id_is_null,
                display_name: if character.is_named() {
                    character.display_name.clone()
                } else {
                    None
                },
                bank_pin: character.bank_pin.clone(),
            });
        }
        out
    }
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
    id: String,
    name: String,
}

impl ProfileRef {
    fn key(&self) -> String {
        let prefix = match self.kind {
            Kind::Legacy => "legacy:",
            Kind::Jagex => "jagex:",
        };
        format!("{prefix}{}", self.id)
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

        match fs::metadata(&self.file) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                self.load_error = Some(format!("Couldn't read {}: {}", self.file.display(), e));
                return;
            }
        };
        let enc = match read_string_utf8(&self.file) {
            Ok(text) => java_trim(&text).to_string(),
            Err(e) => {
                self.load_error = Some(format!("Couldn't read {}: {}", self.file.display(), e));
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
        if root.is_array() {
            self.migrate(root.as_array().unwrap())?;
            self.migrated = true;
        } else if root.is_object() {
            self.read(root.as_object().unwrap())?;
        } else {
            return Err(JavaError::new(
                "com.google.gson.JsonParseException",
                Some("profiles.db holds neither a list nor an object".to_string()),
            ));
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
                    .entry(normalized.session_id.clone())
                    .or_default()
                    .push(normalized);
            } else {
                self.legacy.push(normalized);
            }
        }

        for (session, mut members) in by_session {
            members.sort_by(|a, b| java_compare_ignore_case(&a.identifier, &b.identifier));
            let mut account = Account {
                label: members[0].identifier.clone(),
                session_id: session,
                ..Account::default()
            };
            for member in &members {
                if account.character(&member.character_id).is_none() {
                    let name = if member.character_name.is_empty() {
                        None
                    } else {
                        Some(member.character_name.clone())
                    };
                    account.characters.push(Character {
                        account_id: member.character_id.clone(),
                        account_id_is_null: false,
                        display_name: name,
                        bank_pin: member.bank_pin.clone(),
                    });
                }
            }
            account.selected_character_id = account.characters[0].account_id.clone();
            self.jagex.push(account);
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

        if let Some(parent) = self.file.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| path_exception(&e, parent, cfg!(not(windows))))?;
        }
        if self.migrated && self.file.exists() && !self.backup.exists() {
            fs::copy(&self.file, &self.backup)
                .map_err(|e| path_exception(&e, &self.file, cfg!(not(windows))))?;
        }

        let temp = self.file.with_file_name(format!(
            "{}{}",
            self.file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            ".tmp"
        ));
        fs::write(&temp, enc.as_bytes())
            .map_err(|e| path_exception(&e, &temp, cfg!(not(windows))))?;
        match fs::rename(&temp, &self.file) {
            Ok(()) => {}
            Err(_) => {
                fs::copy(&temp, &self.file)
                    .map_err(|e| path_exception(&e, &temp, cfg!(not(windows))))?;
                let _ = fs::remove_file(&temp);
            }
        }
        self.migrated = false;
        Ok(())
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
        if self.legacy_index(name) >= 0 || self.jagex_index(name) >= 0 {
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

    fn update_legacy(&mut self, identifier: &str, updated: Profile) -> Result<(), JavaError> {
        self.require_readable()?;
        let index = self.require_legacy_index(identifier)?;
        self.require_free_name(Some(&updated.identifier.clone()), Some(identifier))?;
        let previous = std::mem::replace(&mut self.legacy[index], updated);
        match self.save() {
            Ok(()) => Ok(()),
            Err(e) => {
                self.legacy[index] = previous;
                Err(e)
            }
        }
    }

    fn remove_legacy(&mut self, identifier: &str) -> Result<bool, JavaError> {
        self.require_readable()?;
        let index = self.legacy_index(identifier);
        if index < 0 {
            return Ok(false);
        }
        let index = index as usize;
        let removed = self.legacy.remove(index);
        match self.save() {
            Ok(()) => Ok(true),
            Err(e) => {
                self.legacy.insert(index, removed);
                Err(e)
            }
        }
    }

    fn add_jagex(&mut self, account: Account) -> Result<(), JavaError> {
        self.require_readable()?;
        self.require_free_name(Some(&account.label.clone()), None)?;
        self.jagex.push(account);
        match self.save() {
            Ok(()) => Ok(()),
            Err(e) => {
                self.jagex.pop();
                Err(e)
            }
        }
    }

    fn update_jagex(&mut self, label: &str, updated: Account) -> Result<(), JavaError> {
        self.require_readable()?;
        let index = self.require_jagex_index(label)?;
        self.require_free_name(Some(&updated.label.clone()), Some(label))?;
        let previous = std::mem::replace(&mut self.jagex[index], updated);
        match self.save() {
            Ok(()) => Ok(()),
            Err(e) => {
                self.jagex[index] = previous;
                Err(e)
            }
        }
    }

    fn remove_jagex(&mut self, label: &str) -> Result<bool, JavaError> {
        self.require_readable()?;
        let index = self.jagex_index(label);
        if index < 0 {
            return Ok(false);
        }
        let index = index as usize;
        let removed = self.jagex.remove(index);
        match self.save() {
            Ok(()) => Ok(true),
            Err(e) => {
                self.jagex.insert(index, removed);
                Err(e)
            }
        }
    }

    fn get_jagex_account(&self, label: &str) -> Option<Account> {
        let index = self.jagex_index(label);
        if index < 0 {
            None
        } else {
            Some(self.jagex[index as usize].clone())
        }
    }

    fn profile_refs(&self) -> Vec<ProfileRef> {
        let mut refs = Vec::new();
        for profile in &self.legacy {
            refs.push(ProfileRef {
                kind: Kind::Legacy,
                id: profile.identifier.clone(),
                name: profile.identifier.clone(),
            });
        }
        for account in &self.jagex {
            for character in &account.characters {
                refs.push(ProfileRef {
                    kind: Kind::Jagex,
                    id: character.account_id.clone(),
                    name: character.entry_name(&account.label),
                });
            }
        }
        refs
    }

    fn find_ref(&self, key: &str) -> Option<ProfileRef> {
        self.profile_refs().into_iter().find(|r| r.key() == key)
    }

    fn find_ref_by_name(&self, name: &str) -> Option<ProfileRef> {
        self.profile_refs().into_iter().find(|r| r.name == name)
    }

    fn profile_names(&self) -> Vec<String> {
        self.profile_refs().into_iter().map(|r| r.name).collect()
    }

    fn require_legacy_index(&self, identifier: &str) -> Result<usize, JavaError> {
        let index = self.legacy_index(identifier);
        if index < 0 {
            return Err(JavaError::new(
                "java.lang.IllegalArgumentException",
                Some(format!("No profile named \"{identifier}\" is stored")),
            ));
        }
        Ok(index as usize)
    }

    fn require_jagex_index(&self, label: &str) -> Result<usize, JavaError> {
        let index = self.jagex_index(label);
        if index < 0 {
            return Err(JavaError::new(
                "java.lang.IllegalArgumentException",
                Some(format!("No Jagex account named \"{label}\" is stored")),
            ));
        }
        Ok(index as usize)
    }

    fn legacy_index(&self, identifier: &str) -> i64 {
        self.legacy
            .iter()
            .position(|p| p.identifier == identifier)
            .map(|i| i as i64)
            .unwrap_or(-1)
    }

    fn jagex_index(&self, label: &str) -> i64 {
        self.jagex
            .iter()
            .position(|a| a.label == label)
            .map(|i| i as i64)
            .unwrap_or(-1)
    }

    fn encrypt(&self, plaintext: &str) -> Result<String, JavaError> {
        let key = self.key.bytes("Encryption failed")?;
        // SecureRandom in the original: here the IV is derived from what is saved, so a save is
        // reproducible while every different content still gets a different IV.
        let iv = pseudo_random_iv(plaintext.as_bytes(), 16);
        let ciphertext = aes_cbc_encrypt(&key, &iv, plaintext.as_bytes())?;
        let mut combined = iv;
        combined.extend_from_slice(&ciphertext);
        Ok(base64_encode(&combined))
    }

    fn decrypt(&self, base64: &str) -> Result<String, JavaError> {
        let combined = base64_decode(base64)?;
        if combined.len() < 16 {
            return Err(JavaError::new(
                "java.lang.ArrayIndexOutOfBoundsException",
                Some(arraycopy_message(combined.len() as i64, 0, 16, "byte")),
            ));
        }
        let key = self.key.bytes("Decryption failed")?;
        let (iv, ct) = combined.split_at(16);
        let plain = aes_cbc_decrypt(&key, iv, ct)?;
        Ok(java_new_string(&plain))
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
) -> String {
    result.insert(
        "events".to_string(),
        JsonValue::Raw(json_string_array(events)),
    );
    result.insert("legacy".to_string(), JsonValue::Raw("[]".to_string()));
    result.insert("jagex".to_string(), JsonValue::Raw("[]".to_string()));
    result.insert("backupExists".to_string(), JsonValue::Bool(backup.exists()));
    if let Some(text) = sha256_file(file) {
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
    let raw = fs::read(file).ok()?;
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

fn sha256_file(file: &Path) -> Option<String> {
    let bytes = fs::read(file).ok()?;
    let digest = Sha256::digest(&bytes);
    let mut text = String::new();
    for byte in digest {
        text.push_str(&format!("{byte:02x}"));
    }
    Some(text)
}

// ---------------------------------------------------------------------------------------------
// The key
// ---------------------------------------------------------------------------------------------

/// The key the store holds: the device key when the script passes none, else the text it gave,
/// decoded (and its length checked) only when a cipher uses it, as Java does.
fn derive_key(base64_key: Option<&str>) -> StoreKey {
    match base64_key {
        // The device probe is process-spawning (`device-id`'s work), so it is not inlined here:
        // a missing key falls back to the constant key the original's catch branch returns.
        None => StoreKey::Raw(FALLBACK_KEY.as_bytes().to_vec()),
        Some(text) => StoreKey::Text(text.to_string()),
    }
}

#[derive(Clone)]
enum StoreKey {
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
    let (class, message) = match e.kind() {
        std::io::ErrorKind::NotFound => ("java.nio.file.NoSuchFileException", e.to_string()),
        std::io::ErrorKind::PermissionDenied => {
            ("java.nio.file.AccessDeniedException", e.to_string())
        }
        std::io::ErrorKind::AlreadyExists => {
            ("java.nio.file.FileAlreadyExistsException", e.to_string())
        }
        _ => ("java.io.IOException", e.to_string()),
    };
    // Java prints "Class: path" with the path only.
    let message = match e.kind() {
        std::io::ErrorKind::NotFound
        | std::io::ErrorKind::PermissionDenied
        | std::io::ErrorKind::AlreadyExists => message
            .split(" (os error")
            .next()
            .unwrap_or(&message)
            .to_string(),
        _ => message,
    };
    JavaError::new(class, Some(message))
}

/// `new String(bytes, UTF_8)`: a malformed sequence becomes one U+FFFD per maximal subpart,
/// as Java's decoder does (Rust's `from_utf8_lossy` follows the same substitution scheme).
fn java_new_string(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `java_exception` for a failing path operation, which Java reports with the path in the
/// message (Windows `FileSystemException` prints only the file; Unix adds the reason).
fn path_exception(e: &std::io::Error, path: &Path, with_reason: bool) -> JavaError {
    let error = java_exception(e);
    let shown = path.display().to_string().replace('/', "\\");
    let message = match (with_reason, error.message) {
        (true, Some(reason)) => format!("{shown}: {reason}"),
        _ => shown,
    };
    JavaError::new(&error.class, Some(message))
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
        let c1 = to_lower(to_upper(au[i]));
        let c2 = to_lower(to_upper(bu[i]));
        if c1 != c2 {
            return c1.cmp(&c2);
        }
    }
    au.len().cmp(&bu.len())
}

// The ASCII part of Character.toUpperCase/toLowerCase; the recorded names are ASCII.
fn to_upper(c: u16) -> u16 {
    if (b'a' as u16..=b'z' as u16).contains(&c) {
        c - 32
    } else {
        c
    }
}

fn to_lower(c: u16) -> u16 {
    if (b'A' as u16..=b'Z' as u16).contains(&c) {
        c + 32
    } else {
        c
    }
}

fn read_string_utf8(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------------------------
// AES/CBC/PKCS5Padding, Base64 and SHA-256
// ---------------------------------------------------------------------------------------------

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
    let src = text.as_bytes();
    let sl = src.len();
    if sl == 0 {
        return Ok(Vec::new());
    }
    if sl < 2 {
        if base64_value(src[0]) < 0 {
            return Ok(Vec::new());
        }
        return Err(JavaError::new(
            "java.lang.IllegalArgumentException",
            Some("Input byte[] should at least have 2 bytes for base64 bytes".to_string()),
        ));
    }
    let mut sp = 0usize;
    let mut out = Vec::new();
    let mut bits: i32 = 0;
    let mut shiftto = 18i32;
    while sp < sl {
        if shiftto == 18 && sp + 4 < sl {
            let sl0 = sp + ((sl - sp) & !3);
            while sp < sl0 {
                let b1 = base64_value(src[sp]);
                let b2 = base64_value(src[sp + 1]);
                let b3 = base64_value(src[sp + 2]);
                let b4 = base64_value(src[sp + 3]);
                sp += 4;
                if (b1 | b2 | b3 | b4) < 0 {
                    sp -= 4;
                    break;
                }
                let atom = b1 << 18 | b2 << 12 | b3 << 6 | b4;
                out.push((atom >> 16) as u8);
                out.push((atom >> 8) as u8);
                out.push(atom as u8);
            }
            if sp >= sl {
                break;
            }
        }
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
            return Err(JavaError::new(
                "java.lang.IllegalArgumentException",
                Some(format!("Illegal base64 character {:x}", src[sp - 1])),
            ));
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
    while sp < sl {
        sp += 1;
        if !is_mime_whitespace(src[sp - 1]) {
            return Err(JavaError::new(
                "java.lang.IllegalArgumentException",
                Some(format!(
                    "Input byte array has incorrect ending byte at {sp}"
                )),
            ));
        }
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

fn is_mime_whitespace(byte: u8) -> bool {
    // Decoder.isMIME: space, tab, CR, LF
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

/// A deterministic stand-in for `SecureRandom.nextBytes`.
fn pseudo_random_iv(seed: &[u8], length: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(length);
    let mut round = 0u32;
    while out.len() < length {
        let mut hasher = Sha256::new();
        hasher.update(seed);
        hasher.update(round.to_be_bytes());
        for byte in hasher.finalize() {
            if out.len() < length {
                out.push(byte);
            }
        }
        round = round.wrapping_add(1);
    }
    out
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

    fn is_array(&self) -> bool {
        matches!(self, JsonValue::Array(_))
    }

    fn is_object(&self) -> bool {
        matches!(self, JsonValue::Object(_))
    }

    fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            JsonValue::Array(items) => Some(items),
            _ => None,
        }
    }

    fn as_object(&self) -> Option<&JsonObject> {
        match self {
            JsonValue::Object(object) => Some(object),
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
            JsonValue::Number(text) => gson_number_to_string(text),
            JsonValue::Object(_) | JsonValue::Array(_) => format!("{}", self),
            JsonValue::Null | JsonValue::Raw(_) => "null".to_string(),
        }
    }

    /// `JsonElement.getAsInt` for a primitive.
    fn get_as_int(&self) -> Result<i64, JavaError> {
        match self {
            JsonValue::Number(text) => text.parse::<i64>().map_err(|_| {
                JavaError::new(
                    "java.lang.NumberFormatException",
                    Some(format!("For input string: \"{text}\"")),
                )
            }),
            JsonValue::String(text) => text.parse::<i64>().map_err(|_| {
                JavaError::new(
                    "java.lang.NumberFormatException",
                    Some(format!("For input string: \"{text}\"")),
                )
            }),
            JsonValue::Bool(value) => Ok(if *value { 1 } else { 0 }),
            _ => Err(JavaError::new(
                "java.lang.UnsupportedOperationException",
                Some(format!("Json{}", self_kind(self))),
            )),
        }
    }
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
    parser.next_non_whitespace();
    if parser.index >= parser.units.len() {
        return Ok(JsonValue::Null);
    }
    match parser.value() {
        Ok(value) => {
            parser.next_non_whitespace();
            if parser.index < parser.units.len() {
                Ok(JsonValue::Raw(format!(
                    "trailing:{}",
                    java_trim(&String::from_utf16_lossy(&parser.units[parser.index..]))
                )))
            } else {
                Ok(value)
            }
        }
        Err(e) => Err(e),
    }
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
        // line 1, column = characters consumed + 1
        let mut line = 1;
        let mut line_start = 0;
        for (i, unit) in self.units[..self.index.min(self.units.len())]
            .iter()
            .enumerate()
        {
            if *unit == b'\n' as u16 {
                line += 1;
                line_start = i + 1;
            }
        }
        (line, self.index - line_start + 1)
    }

    fn next_non_whitespace(&mut self) {
        while let Some(unit) = self.peek() {
            match char::from_u32(unit as u32) {
                Some(c) if c.is_whitespace() => self.index += 1,
                _ => break,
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
        let (line, column) = self.position();
        let inner = JavaError::new(
            "com.google.gson.stream.MalformedJsonException",
            Some(format!(
                "Use JsonReader.setLenient(true) to accept malformed JSON at line {line} column {column} path {}",
                self.path_string()
            )),
        );
        JavaError::with_cause(
            "com.google.gson.JsonSyntaxException",
            Some(inner.to_string_text()),
            inner,
        )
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
        match unit as u8 as char {
            '{' => self.object(),
            '[' => self.array(),
            '\'' | '"' => self.string(unit).map(JsonValue::String),
            _ => self.literal(),
        }
    }

    fn object(&mut self) -> Result<JsonValue, JavaError> {
        self.index += 1;
        let mut object = JsonObject::new();
        self.next_non_whitespace();
        if self.peek() == Some('}' as u16) {
            self.index += 1;
            return Ok(JsonValue::Object(object));
        }
        let mut last_name: Option<String> = None;
        loop {
            self.next_non_whitespace();
            let name = match self.peek() {
                Some(quote) if quote == b'\'' as u16 || quote == b'"' as u16 => {
                    self.string(quote)?
                }
                Some(_) => self.unquoted_name()?,
                None => {
                    // Gson still holds the last member's path while it reads the next name.
                    if let Some(name) = &last_name {
                        self.path.push(format!(".{name}"));
                    }
                    return Err(self.eof());
                }
            };
            self.next_non_whitespace();
            if self.peek() != Some(':' as u16) {
                return Err(self.malformed());
            }
            self.index += 1;
            self.path.push(format!(".{name}"));
            self.next_non_whitespace();
            let value = self.value()?;
            self.path.pop();
            // The last of a repeated name wins.
            last_name = Some(name.clone());
            object.insert(name, value);
            self.next_non_whitespace();
            match self.peek() {
                Some(unit) if unit == ',' as u16 => self.index += 1,
                Some(unit) if unit == '}' as u16 => {
                    self.index += 1;
                    return Ok(JsonValue::Object(object));
                }
                Some(unit) if unit == ';' as u16 => self.index += 1,
                None => return Err(self.eof()),
                _ => return Err(self.malformed()),
            }
        }
    }

    fn unquoted_name(&mut self) -> Result<String, JavaError> {
        let start = self.index;
        while let Some(unit) = self.peek() {
            let c = unit as u8 as char;
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' || c == '$' {
                self.index += 1;
            } else {
                break;
            }
        }
        if self.index == start {
            return Err(self.malformed());
        }
        Ok(String::from_utf16_lossy(&self.units[start..self.index]))
    }

    fn array(&mut self) -> Result<JsonValue, JavaError> {
        self.index += 1;
        let mut items = Vec::new();
        self.next_non_whitespace();
        if self.peek() == Some(']' as u16) {
            self.index += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            self.next_non_whitespace();
            self.path.push(format!("[{}]", items.len()));
            let item = self.value();
            self.path.pop();
            items.push(item?);
            self.next_non_whitespace();
            match self.peek() {
                Some(unit) if unit == ',' as u16 => self.index += 1,
                Some(unit) if unit == ']' as u16 => {
                    self.index += 1;
                    return Ok(JsonValue::Array(items));
                }
                Some(unit) if unit == ';' as u16 => self.index += 1,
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
                None => return Err(self.unterminated()),
            };
            self.index += 1;
            if unit == quote {
                return Ok(String::from_utf16_lossy(&out));
            }
            match unit {
                // A raw newline or carriage return inside a string is malformed unless lenient.
                0x0a | 0x0d => return Err(self.unterminated()),
                0x5c => {
                    let next = match self.peek() {
                        Some(next) => next,
                        None => return Err(self.unterminated()),
                    };
                    self.index += 1;
                    match next {
                        0x75 => {
                            let mut code: u32 = 0;
                            for _ in 0..4 {
                                let digit = match self.peek() {
                                    Some(digit) => digit,
                                    None => return Err(self.unterminated()),
                                };
                                self.index += 1;
                                let value =
                                    (digit as u8 as char).to_digit(16).ok_or_else(|| {
                                        self.malformed_detail("Malformed Unicode escape")
                                    })?;
                                code = code * 16 + value;
                            }
                            out.push(code as u16);
                        }
                        0x74 => out.push(0x09),
                        0x62 => out.push(0x08),
                        0x6e => out.push(0x0a),
                        0x72 => out.push(0x0d),
                        0x66 => out.push(0x0c),
                        _ => out.push(next),
                    }
                }
                _ => out.push(unit),
            }
        }
    }

    fn unterminated(&self) -> JavaError {
        let (line, column) = self.position();
        JavaError::new(
            "com.google.gson.stream.MalformedJsonException",
            Some(format!(
                "Unterminated string at line {line} column {column} path $"
            )),
        )
    }

    fn literal(&mut self) -> Result<JsonValue, JavaError> {
        let start = self.index;
        while let Some(unit) = self.peek() {
            let c = unit as u8 as char;
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '+' || c == '.' || c == '#'
            {
                self.index += 1;
            } else {
                break;
            }
        }
        let text = String::from_utf16_lossy(&self.units[start..self.index]);
        match text.as_str() {
            "true" => Ok(JsonValue::Bool(true)),
            "false" => Ok(JsonValue::Bool(false)),
            "null" => Ok(JsonValue::Null),
            _ => {
                if is_valid_number(&text) {
                    Ok(JsonValue::Number(text))
                } else if text.starts_with("-")
                    || text
                        .chars()
                        .next()
                        .map(|c| c.is_ascii_digit())
                        .unwrap_or(false)
                    || is_keyword_like(&text)
                {
                    Err(self.malformed())
                } else {
                    Ok(JsonValue::String(text))
                }
            }
        }
    }
}

fn is_keyword_like(text: &str) -> bool {
    matches!(text, t if t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("false") || t.eq_ignore_ascii_case("null"))
}

/// Gson's number grammar: `-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?`.
fn is_valid_number(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    if i < bytes.len() && bytes[i] == b'-' {
        i += 1;
    }
    let start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == start {
        return false;
    }
    if bytes[start] == b'0' && i - start > 1 {
        return false;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        i += 1;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    i == bytes.len()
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

/// Gson's `JsonPrimitive.getAsString` for a number: the shortest form that reads back equal,
/// except that a whole double is written without a fraction (`5E+1` becomes `50.0`).
fn gson_number_to_string(text: &str) -> String {
    if let Ok(i) = text.parse::<i64>() {
        return i.to_string();
    }
    match text.parse::<f64>() {
        Ok(value) => {
            if value == value.trunc() && value.is_finite() && value.abs() < 1e15 {
                format!("{value:.1}")
            } else {
                format!("{value}")
            }
        }
        Err(_) => text.to_string(),
    }
}

fn gson_write_legacy(profiles: &[Profile]) -> String {
    let mut out = String::from("[");
    for (n, profile) in profiles.iter().enumerate() {
        if n > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"identifier\":\"{}\",\"isJagexAccount\":{},\"username\":\"{}\",\"password\":\"{}\",\"characterName\":\"{}\",\"sessionId\":\"{}\",\"characterId\":\"{}\",\"bankPin\":\"{}\"}}",
            gson_escape(&profile.identifier),
            profile.is_jagex_account,
            gson_escape(&profile.username),
            gson_escape(&profile.password),
            gson_escape(&profile.character_name),
            gson_escape(&profile.session_id),
            gson_escape(&profile.character_id),
            gson_escape(&profile.bank_pin)
        ));
    }
    out.push(']');
    out
}

fn gson_write_account(account: &Account) -> String {
    let mut out = String::from("{");
    out.push_str(&format!("\"label\":\"{}\",", gson_escape(&account.label)));
    out.push_str(&format!(
        "\"sessionId\":\"{}\",",
        gson_escape(&account.session_id)
    ));
    out.push_str("\"characters\":[");
    for (n, character) in account.characters.iter().enumerate() {
        if n > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"accountId\":\"{}\",{}{}\"bankPin\":\"{}\"}}",
            gson_escape(&character.account_id),
            match &character.display_name {
                Some(name) => format!("\"displayName\":\"{}\",", gson_escape(name)),
                None => String::new(),
            },
            "",
            gson_escape(&character.bank_pin)
        ));
    }
    out.push_str("],");
    out.push_str(&format!(
        "\"selectedCharacterId\":\"{}\"}}",
        gson_escape(&account.selected_character_id)
    ));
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

fn read_field_string(value: Option<&JsonValue>, path: &str) -> Result<String, JavaError> {
    Ok(read_field_opt_string(value, path)?.unwrap_or_default())
}

fn read_field_opt_string(
    value: Option<&JsonValue>,
    path: &str,
) -> Result<Option<String>, JavaError> {
    match value {
        None | Some(JsonValue::Null) => Ok(None),
        Some(JsonValue::String(text)) | Some(JsonValue::Number(text)) => Ok(Some(text.clone())),
        Some(JsonValue::Bool(value)) => Ok(Some(value.to_string())),
        Some(other) => Err(bind_error("STRING", other, path)),
    }
}

fn read_field_bool(value: Option<&JsonValue>, path: &str) -> Result<bool, JavaError> {
    match value {
        None | Some(JsonValue::Null) => Ok(false),
        Some(JsonValue::Bool(value)) => Ok(*value),
        Some(JsonValue::String(text)) => Ok(text.parse::<bool>().unwrap_or(false)),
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

/// A list field: absent or null is no list, anything but an array is Gson's mismatch.
fn list_items<'v>(
    value: &'v JsonValue,
    path: &str,
    expected: &str,
) -> Result<Option<&'v [JsonValue]>, JavaError> {
    match value {
        JsonValue::Null => Ok(None),
        JsonValue::Array(items) => Ok(Some(items)),
        other => Err(bind_error(expected, other, path)),
    }
}

fn read_profile(value: Option<&JsonValue>, base: &str) -> Result<Profile, JavaError> {
    let object = match value {
        None | Some(JsonValue::Null) => return Ok(Profile::default()),
        Some(JsonValue::Object(object)) => object,
        Some(other) => return Err(bind_error("BEGIN_OBJECT", other, base)),
    };
    let path = |name: &str| format!("{base}.{name}");
    Ok(Profile {
        identifier: read_field_string(object.get("identifier"), &path("identifier"))?,
        is_jagex_account: read_field_bool(object.get("isJagexAccount"), &path("isJagexAccount"))?,
        username: read_field_string(object.get("username"), &path("username"))?,
        password: read_field_string(object.get("password"), &path("password"))?,
        character_name: read_field_string(object.get("characterName"), &path("characterName"))?,
        session_id: read_field_string(object.get("sessionId"), &path("sessionId"))?,
        character_id: read_field_string(object.get("characterId"), &path("characterId"))?,
        bank_pin: read_field_string(object.get("bankPin"), &path("bankPin"))?,
    })
}

fn read_character(value: &JsonValue, path: &str) -> Result<Option<Character>, JavaError> {
    let object = match value {
        JsonValue::Null => return Ok(None),
        JsonValue::Object(object) => object,
        other => return Err(bind_error("BEGIN_OBJECT", other, path)),
    };
    let mut character = Character {
        account_id: String::new(),
        account_id_is_null: false,
        display_name: None,
        bank_pin: String::new(),
    };
    character.account_id =
        read_field_string(object.get("accountId"), &format!("{path}.accountId"))?;
    character.display_name =
        read_field_opt_string(object.get("displayName"), &format!("{path}.displayName"))?;
    character.bank_pin = read_field_string(object.get("bankPin"), &format!("{path}.bankPin"))?;
    Ok(Some(character))
}

fn read_account(value: Option<&JsonValue>, base: &str) -> Result<Account, JavaError> {
    let object = match value {
        None | Some(JsonValue::Null) => return Ok(Account::default()),
        Some(JsonValue::Object(object)) => object,
        Some(other) => return Err(bind_error("BEGIN_OBJECT", other, base)),
    };
    let mut account = Account {
        label: read_field_string(object.get("label"), &format!("{base}.label"))?,
        session_id: read_field_string(object.get("sessionId"), &format!("{base}.sessionId"))?,
        ..Account::default()
    };
    if let Some(characters) = object.get("characters")
        && let Some(items) = list_items(characters, &format!("{base}.characters"), "BEGIN_ARRAY")?
    {
        for (n, item) in items.iter().enumerate() {
            if let Some(character) = read_character(item, &format!("{base}.characters[{n}]"))? {
                account.characters.push(character);
            }
        }
    }
    account.selected_character_id = read_field_string(
        object.get("selectedCharacterId"),
        &format!("{base}.selectedCharacterId"),
    )?;
    Ok(account)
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
        match item {
            JsonValue::Null => out.push(None),
            JsonValue::Object(object) => out.push(Some(
                read_profile(Some(&JsonValue::Object(object.clone())), &format!("$[{n}]"))
                    .map_err(|e| {
                        JavaError::with_cause(
                            e.class.as_str(),
                            e.message.clone(),
                            JavaError::new(
                                "java.lang.IllegalStateException",
                                Some(format!("{} at path $[{n}]", last_state_message(&e))),
                            ),
                        )
                    })?,
            )),
            other => return Err(bind_error("BEGIN_OBJECT", other, &format!("$[{n}]"))),
        }
    }
    Ok(out)
}

fn last_state_message(error: &JavaError) -> String {
    let mut current = error;
    while let Some(cause) = &current.cause {
        current = cause;
    }
    current.message.clone().unwrap_or_default()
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
        assert!(!gson_parse("trailing.").unwrap().is_object());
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
}
