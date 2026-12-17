use crate::jdk::{self, Platform};
use crate::log;
use crate::startup::version_gate::UpdateDialog;
use crate::startup::{self, Handoff, PreparedStartup};
use jni::objects::{JObject, JObjectArray, JString, JValue};
use jni::sys::{
    JNI_EDETACHED, JNI_OK, JNI_VERSION_1_1, JNI_VERSION_1_8, JavaVM as RawJavaVM, JavaVMInitArgs,
    JavaVMOption, jint,
};
use std::ffi::{CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const STACK_SIZE_MINIMUM: usize = 64 * 1024;

const DEFAULT_CHILD_JVM_FLAGS: &[&str] = &[
    "-XX:+DisableAttachMechanism",
    "-Drunelite.launcher.blacklistedDlls=RTSSHooks.dll,RTSSHooks64.dll,NahimicOSD.dll,NahimicMSIOSD.dll,Nahimic2OSD.dll,Nahimic2DevProps.dll,k_fps32.dll,k_fps64.dll,SS2DevProps.dll,SS2OSD.dll,GTIII-OSD64-GL.dll,GTIII-OSD64-VK.dll,GTIII-OSD64.dll",
    "-XX:CompileThreshold=1500",
    "-XX:+UseStringDeduplication",
    // Shenandoah in compact mode gives the heap back a second after startup's garbage is gone
    // (ADR-027): the one `HeapTrim` collection after startup starts a concurrent cycle. A cycle
    // at 5% allocated instead of compact's 10% starts on a smaller heap and returns more: 48 MB
    // less commit in a logged-in client for one more cycle in four minutes (ADR-028). No heap
    // size is set here.
    "-XX:+UnlockExperimentalVMOptions",
    "-XX:+UseShenandoahGC",
    "-XX:ShenandoahGCHeuristics=compact",
    "-XX:ShenandoahUncommitDelay=1000",
    "-XX:ShenandoahAllocationThreshold=5",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitArgs {
    pub jvm_opts: Vec<String>,
    pub app_args: Vec<String>,
    pub direct: bool,
}

/// Splits raw CLI arguments (after argv[0]): `-J<opt>` tokens move to `jvm_opts`
/// in order (empty `-J` ignored); all remaining tokens stay in `app_args`.
/// `direct` is true iff `app_args` contains the exact token `-safeLaunch`.
pub fn split_argv<I, S>(args: I) -> SplitArgs
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut jvm_opts = Vec::new();
    let mut app_args = Vec::new();
    for raw in args {
        let s: String = raw.into();
        if let Some(rest) = s.strip_prefix("-J") {
            if !rest.is_empty() {
                jvm_opts.push(rest.to_string());
            }
        } else {
            app_args.push(s);
        }
    }
    let direct = app_args.iter().any(|a| a == "-safeLaunch");
    SplitArgs {
        jvm_opts,
        app_args,
        direct,
    }
}

/// Parses the last `-Xss<size>` option in `jvm_opts`, applying the 64 KiB floor.
pub fn parse_xss_bytes(jvm_opts: &[String]) -> Option<usize> {
    let mut result = None;
    for opt in jvm_opts {
        if let Some(rest) = opt.strip_prefix("-Xss")
            && let Some(bytes) = parse_jvm_size(rest)
        {
            result = Some(bytes.max(STACK_SIZE_MINIMUM));
        }
    }
    result
}

fn parse_jvm_size(raw: &str) -> Option<usize> {
    if raw.is_empty() {
        return None;
    }
    let (digits, mult): (&str, usize) = match raw.as_bytes().last().copied()? {
        b'k' | b'K' => (&raw[..raw.len() - 1], 1024),
        b'm' | b'M' => (&raw[..raw.len() - 1], 1024 * 1024),
        b'g' | b'G' => (&raw[..raw.len() - 1], 1024 * 1024 * 1024),
        _ => (raw, 1),
    };
    let n: usize = digits.parse().ok()?;
    n.checked_mul(mult)
}

pub fn build_jvm_options(
    jar_path: &Path,
    app_args: &[String],
    jvm_opts: &[String],
    startup_java: bool,
    log_tee_rust: bool,
) -> Vec<String> {
    let mut opts = Vec::new();
    opts.push(format!("-Djava.class.path={}", jar_path.display()));
    opts.push("-Dvitalite.hosted=true".to_string());
    opts.push("-Dsun.java.launcher=SUN_STANDARD".to_string());

    if app_args.is_empty() {
        opts.push("-Dsun.java.command=com.tonic.vitalite.Main".to_string());
    } else {
        opts.push(format!(
            "-Dsun.java.command=com.tonic.vitalite.Main {}",
            app_args.join(" ")
        ));
    }

    if log_tee_rust {
        opts.push("-Dvitalite.log.tee=rust".to_string());
    }
    if startup_java {
        opts.push("-Dvitalite.startup=java".to_string());
    }

    for &flag in DEFAULT_CHILD_JVM_FLAGS {
        opts.push(flag.to_string());
    }

    for opt in jvm_opts {
        opts.push(opt.clone());
    }

    opts
}

/// HotSpot `exit` hook registered via `JavaVMOption { optionString: "exit", extraInfo }`.
/// Must not return.
extern "C" fn jvm_exit_hook(code: c_int) -> ! {
    crate::log_tee::flush();
    std::process::exit(code)
}

#[repr(C)]
struct Jdk11InitArgs {
    version: jint,
    properties: *mut *mut c_char,
    check_source: jint,
    native_stack_size: jint,
    java_stack_size: jint,
    min_heap_size: jint,
    max_heap_size: jint,
    verify_mode: jint,
    classpath: *const c_char,
    vfprintf: *const c_void,
    exit: *const c_void,
    abort: *const c_void,
    enable_class_gc: jint,
    enable_verbose_gc: jint,
    disable_async_gc: jint,
    verbose: jint,
    debugging: jint,
    debug_port: jint,
}

type CreateJavaVmFn =
    unsafe extern "system" fn(*mut *mut RawJavaVM, *mut *mut c_void, *mut c_void) -> jint;
type GetDefaultInitArgsFn = unsafe extern "system" fn(*mut c_void) -> jint;

struct LoadedJvmLib {
    _lib: libloading::Library,
    create_java_vm: CreateJavaVmFn,
    get_default_init_args: GetDefaultInitArgsFn,
}

// SAFETY: Function pointers live for the lifetime of the loaded dynamic library,
// which is stored in a process-lifetime OnceLock.
unsafe impl Send for LoadedJvmLib {}
unsafe impl Sync for LoadedJvmLib {}

static LOADED_JVM: OnceLock<LoadedJvmLib> = OnceLock::new();

#[cfg(windows)]
static PRELOADED_CRTS: OnceLock<Vec<libloading::Library>> = OnceLock::new();

#[cfg(windows)]
fn preload_windows_crt(jdk_dir: &Path) {
    let bin_dir = jdk_dir.join("bin");
    let Ok(entries) = std::fs::read_dir(&bin_dir) else {
        return;
    };

    let mut msvcr = Vec::new();
    let mut vcruntime = Vec::new();
    let mut msvcp = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if !lower.ends_with(".dll") {
            continue;
        }
        if lower.starts_with("msvcr") {
            msvcr.push((lower, path));
        } else if lower.starts_with("vcruntime") {
            vcruntime.push((lower, path));
        } else if lower.starts_with("msvcp") {
            msvcp.push((lower, path));
        }
    }

    msvcr.sort_by(|a, b| a.0.cmp(&b.0));
    vcruntime.sort_by(|a, b| a.0.cmp(&b.0));
    msvcp.sort_by(|a, b| a.0.cmp(&b.0));

    let mut loaded = Vec::new();
    for (_, path) in msvcr.into_iter().chain(vcruntime).chain(msvcp) {
        // SAFETY: Loading CRT DLLs from the verified Temurin JDK bin directory.
        if let Ok(lib) = unsafe { libloading::Library::new(&path) } {
            loaded.push(lib);
        }
    }
    let _ = PRELOADED_CRTS.set(loaded);
}

fn load_jvm_lib(jdk_dir: &Path, platform: Platform) -> Result<&'static LoadedJvmLib, String> {
    if let Some(lib) = LOADED_JVM.get() {
        return Ok(lib);
    }

    #[cfg(windows)]
    preload_windows_crt(jdk_dir);

    let path = jdk::libjvm_path(jdk_dir, platform);

    #[cfg(unix)]
    let lib = {
        let flags = libc::RTLD_NOW | libc::RTLD_GLOBAL;
        // SAFETY: Opening verified libjvm shared library with RTLD_NOW | RTLD_GLOBAL.
        let unix_lib = unsafe { libloading::os::unix::Library::open(Some(&path), flags) }
            .map_err(|e| format!("Failed to load {}: {e}", path.display()))?;
        libloading::Library::from(unix_lib)
    };

    #[cfg(windows)]
    let lib = {
        // SAFETY: Loading verified jvm.dll from the provisioned JDK.
        unsafe { libloading::Library::new(&path) }
            .map_err(|e| format!("Failed to load {}: {e}", path.display()))?
    };

    // SAFETY: Standard JNI invocation API exports in libjvm.
    let create_java_vm: CreateJavaVmFn = unsafe {
        *lib.get::<CreateJavaVmFn>(b"JNI_CreateJavaVM\0")
            .map_err(|e| format!("Missing JNI_CreateJavaVM in {}: {e}", path.display()))?
    };
    // SAFETY: Standard JNI invocation API export in libjvm.
    let get_default_init_args: GetDefaultInitArgsFn = unsafe {
        *lib.get::<GetDefaultInitArgsFn>(b"JNI_GetDefaultJavaVMInitArgs\0")
            .map_err(|e| {
                format!(
                    "Missing JNI_GetDefaultJavaVMInitArgs in {}: {e}",
                    path.display()
                )
            })?
    };

    let holder = LoadedJvmLib {
        _lib: lib,
        create_java_vm,
        get_default_init_args,
    };
    let _ = LOADED_JVM.set(holder);
    LOADED_JVM
        .get()
        .ok_or_else(|| "Failed to store loaded JVM library".to_string())
}

fn resolve_stack_size(jvm_lib: &LoadedJvmLib, jvm_opts: &[String]) -> Option<usize> {
    if let Some(explicit) = parse_xss_bytes(jvm_opts) {
        return Some(explicit);
    }
    let mut args = Jdk11InitArgs {
        version: JNI_VERSION_1_1,
        properties: std::ptr::null_mut(),
        check_source: 0,
        native_stack_size: 0,
        java_stack_size: 0,
        min_heap_size: 0,
        max_heap_size: 0,
        verify_mode: 0,
        classpath: std::ptr::null(),
        vfprintf: std::ptr::null(),
        exit: std::ptr::null(),
        abort: std::ptr::null(),
        enable_class_gc: 0,
        enable_verbose_gc: 0,
        disable_async_gc: 0,
        verbose: 0,
        debugging: 0,
        debug_port: 0,
    };
    // SAFETY: Passing a zero-initialized JDK1_1InitArgs with version JNI_VERSION_1_1.
    let rc = unsafe { (jvm_lib.get_default_init_args)((&mut args as *mut Jdk11InitArgs).cast()) };
    if rc == JNI_OK && args.java_stack_size > 0 {
        Some((args.java_stack_size as usize).max(STACK_SIZE_MINIMUM))
    } else {
        None
    }
}

pub enum HostRunMode {
    Dialog {
        dialog: UpdateDialog,
        after_stderr: Option<String>,
    },
    Startup {
        jar_path: PathBuf,
        vita_dir: PathBuf,
        hosted_args: Vec<String>,
    },
}

pub fn run_embedded(
    jdk_dir: &Path,
    platform: Platform,
    jvm_options: Vec<String>,
    mode: HostRunMode,
    explicit_jvm_opts: &[String],
) -> i32 {
    let jvm_lib = match load_jvm_lib(jdk_dir, platform) {
        Ok(lib) => lib,
        Err(err) => {
            log::err_line(&err);
            return 1;
        }
    };

    let stack_size = resolve_stack_size(jvm_lib, explicit_jvm_opts);

    #[cfg(target_os = "macos")]
    {
        let key = format!("JAVA_MAIN_CLASS_{}", std::process::id());
        // SAFETY: Set on primordial thread before spawning java-main or creating the JVM.
        unsafe { std::env::set_var(key, "com.tonic.vitalite.Main") };

        let mut builder = std::thread::Builder::new().name("java-main".to_string());
        if let Some(sz) = stack_size {
            builder = builder.stack_size(sz);
        }
        let spawn_res = builder.spawn(move || {
            let code = run_java_main_on_thread(jvm_lib, jvm_options, mode);
            crate::log_tee::flush();
            std::process::exit(code);
        });
        if let Err(e) = spawn_res {
            log::err_line(&format!("Failed to spawn java-main thread: {e}"));
            return 1;
        }
        park_macos_event_loop();
        0
    }

    #[cfg(not(target_os = "macos"))]
    {
        let mut builder = std::thread::Builder::new().name("java-main".to_string());
        if let Some(sz) = stack_size {
            builder = builder.stack_size(sz);
        }
        let handle =
            match builder.spawn(move || run_java_main_on_thread(jvm_lib, jvm_options, mode)) {
                Ok(h) => h,
                Err(e) => {
                    log::err_line(&format!("Failed to spawn java-main thread: {e}"));
                    return 1;
                }
            };
        match handle.join() {
            Ok(code) => code,
            Err(_) => {
                log::err_line("java-main thread panicked");
                1
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn park_macos_event_loop() {
    use core_foundation::base::TCFType;
    use core_foundation::date::CFAbsoluteTime;
    use core_foundation::runloop::{
        CFRunLoop, CFRunLoopRunInMode, CFRunLoopRunResult, CFRunLoopTimer, CFRunLoopTimerContext,
        kCFRunLoopDefaultMode,
    };
    use std::ptr;

    extern "C" fn dummy_timer_cb(
        _timer: core_foundation::runloop::CFRunLoopTimerRef,
        _info: *mut c_void,
    ) {
    }

    let mut ctx = CFRunLoopTimerContext {
        version: 0,
        info: ptr::null_mut(),
        retain: None,
        release: None,
        copyDescription: None,
    };
    let timer = CFRunLoopTimer::new(
        1.0e20 as CFAbsoluteTime,
        0.0,
        0,
        0,
        dummy_timer_cb,
        &mut ctx,
    );
    let run_loop = CFRunLoop::get_current();
    // SAFETY: kCFRunLoopDefaultMode is a valid CoreFoundation run loop mode constant.
    unsafe {
        run_loop.add_timer(&timer, kCFRunLoopDefaultMode);
        loop {
            let result = CFRunLoopRunInMode(kCFRunLoopDefaultMode, 1.0e20, 0);
            if result == CFRunLoopRunResult::Finished as i32 {
                break;
            }
        }
    }
}

fn run_java_main_on_thread(
    jvm_lib: &LoadedJvmLib,
    jvm_options: Vec<String>,
    mode: HostRunMode,
) -> i32 {
    let mut c_strings: Vec<CString> = Vec::with_capacity(jvm_options.len() + 1);
    for opt in &jvm_options {
        match CString::new(opt.as_str()) {
            Ok(cs) => c_strings.push(cs),
            Err(e) => {
                log::err_line(&format!("Invalid JVM option containing NUL byte: {e}"));
                return 1;
            }
        }
    }
    let exit_key = match CString::new("exit") {
        Ok(cs) => cs,
        Err(_) => return 1,
    };

    let mut raw_options: Vec<JavaVMOption> = Vec::with_capacity(c_strings.len() + 1);
    for cs in &c_strings {
        raw_options.push(JavaVMOption {
            optionString: cs.as_ptr().cast_mut(),
            extraInfo: std::ptr::null_mut(),
        });
    }
    raw_options.push(JavaVMOption {
        optionString: exit_key.as_ptr().cast_mut(),
        extraInfo: jvm_exit_hook as *mut c_void,
    });

    let mut init_args = JavaVMInitArgs {
        version: JNI_VERSION_1_8,
        nOptions: raw_options.len() as jint,
        options: raw_options.as_mut_ptr(),
        ignoreUnrecognized: jni::sys::JNI_FALSE,
    };

    let mut vm_ptr: *mut RawJavaVM = std::ptr::null_mut();
    let mut env_ptr: *mut c_void = std::ptr::null_mut();

    // SAFETY: init_args and all referenced CStrings/options live through JNI_CreateJavaVM.
    let rc = unsafe {
        (jvm_lib.create_java_vm)(
            &mut vm_ptr,
            &mut env_ptr,
            (&mut init_args as *mut JavaVMInitArgs).cast(),
        )
    };
    if rc != JNI_OK || vm_ptr.is_null() || env_ptr.is_null() {
        log::err_line(&format!("JNI_CreateJavaVM failed with code {rc}"));
        return 1;
    }

    let exit_code = invoke_hosted_java(vm_ptr, mode);
    crate::log_tee::flush();

    // SAFETY: Detach current thread then DestroyJavaVM per JNI Invocation API spec.
    unsafe {
        let vm_iface = &**vm_ptr;
        let drc = (vm_iface.v1_4.DetachCurrentThread)(vm_ptr);
        if drc != JNI_OK && drc != JNI_EDETACHED {
            log::err_line(&format!("DetachCurrentThread returned {drc}"));
        }
        let _ = (vm_iface.v1_4.DestroyJavaVM)(vm_ptr);
    }

    exit_code
}

fn make_string_array<'local>(
    env: &mut jni::Env<'local>,
    items: &[String],
) -> Result<JObjectArray<'local>, jni::errors::Error> {
    let str_class = env.find_class(jni::jni_str!("java/lang/String"))?;
    let arr = env.new_object_array(items.len() as i32, &str_class, JObject::null())?;
    for (i, item) in items.iter().enumerate() {
        let jstr = env.new_string(item)?;
        arr.set_element(env, i, &jstr)?;
        env.delete_local_ref(jstr);
    }
    env.delete_local_ref(str_class);
    Ok(arr)
}

fn make_byte_matrix<'local>(
    env: &mut jni::Env<'local>,
    rows: &[&[u8]],
) -> Result<JObjectArray<'local>, jni::errors::Error> {
    let byte_arr_class = env.find_class(jni::jni_str!("[B"))?;
    let outer = env.new_object_array(rows.len() as i32, &byte_arr_class, JObject::null())?;
    for (i, row) in rows.iter().enumerate() {
        let inner = vitalite_jni::transfer::new_byte_array(env, row)?;
        let obj: JObject<'_> = inner.into();
        outer.set_element(env, i, &obj)?;
        env.delete_local_ref(obj);
    }
    env.delete_local_ref(byte_arr_class);
    Ok(outer)
}

fn check_java_exception(env: &mut jni::Env<'_>) -> bool {
    if env.exception_check() {
        env.exception_describe();
        true
    } else {
        false
    }
}

fn invoke_hosted_java(vm_ptr: *mut RawJavaVM, mode: HostRunMode) -> i32 {
    // SAFETY: vm_ptr was just created by JNI_CreateJavaVM on this thread.
    let java_vm = unsafe { jni::JavaVM::from_raw(vm_ptr) };

    let res = java_vm.attach_current_thread(|env| -> Result<i32, jni::errors::Error> {
        if let Err(err) = vitalite_jni::register_all(env) {
            log::err_line(&format!("Native registration failed: {err}"));
            return Ok(1);
        }

        let hosted_cls = env.find_class(jni::jni_str!("com/tonic/vitalite/HostedMain"))?;

        match mode {
            HostRunMode::Dialog {
                dialog,
                after_stderr,
            } => {
                let call_res = match dialog {
                    UpdateDialog::UpdateAvailable {
                        current,
                        target,
                        vita,
                    } => {
                        let jcur = env.new_string(&current)?;
                        let jtgt = env.new_string(&target)?;
                        env.call_static_method(
                            &hosted_cls,
                            jni::jni_str!("showUpdateAvailableDialog"),
                            jni::jni_sig!("(Ljava/lang/String;Ljava/lang/String;Z)V"),
                            &[
                                JValue::Object(&jcur),
                                JValue::Object(&jtgt),
                                JValue::Bool(vita),
                            ],
                        )
                    }
                    UpdateDialog::WaitForUpdate { rl_version } => {
                        let jver = env.new_string(&rl_version)?;
                        env.call_static_method(
                            &hosted_cls,
                            jni::jni_str!("showWaitForUpdateDialog"),
                            jni::jni_sig!("(Ljava/lang/String;)V"),
                            &[JValue::Object(&jver)],
                        )
                    }
                    UpdateDialog::OutOfDate => env.call_static_method(
                        &hosted_cls,
                        jni::jni_str!("showOutOfDateDialog"),
                        jni::jni_sig!("()V"),
                        &[],
                    ),
                };
                if check_java_exception(env) {
                    return Ok(1);
                }
                if let Err(err) = call_res {
                    log::err_line(&format!("Failed to show update dialog: {err}"));
                    return Ok(1);
                }
                if let Some(msg) = after_stderr {
                    log::err_line(&msg);
                }
                Ok(0)
            }
            HostRunMode::Startup {
                jar_path,
                vita_dir,
                hosted_args,
            } => {
                let j_args = make_string_array(env, &hosted_args)?;
                let begin_res = env.call_static_method(
                    &hosted_cls,
                    jni::jni_str!("begin"),
                    jni::jni_sig!("([Ljava/lang/String;)Ljava/lang/String;"),
                    &[JValue::Object(&j_args)],
                );
                if check_java_exception(env) {
                    return Ok(1);
                }
                let handoff_obj = match begin_res {
                    Ok(v) => v.l()?,
                    Err(err) => {
                        log::err_line(&format!("Failed to invoke HostedMain.begin: {err}"));
                        return Ok(1);
                    }
                };

                // `VITALITE_STARTUP=java`: `begin` already ran `Main.legacy` and returned null.
                if handoff_obj.is_null() {
                    return Ok(0);
                }
                let handoff_jstr = env.cast_local::<JString>(handoff_obj)?;
                let handoff_json = handoff_jstr.try_to_string(env)?;
                env.delete_local_ref(handoff_jstr);
                let handoff: Handoff = match serde_json::from_str(&handoff_json) {
                    Ok(h) => h,
                    Err(e) => {
                        log::err_line(&format!("Invalid HostedMain.begin handoff JSON: {e}"));
                        return Ok(1);
                    }
                };

                let prepared = match startup::run_middle(&vita_dir, &jar_path, handoff) {
                    Ok(p) => p,
                    Err(code) => return Ok(code),
                };

                let PreparedStartup {
                    jar_urls,
                    runelite,
                    gamepack,
                    certs,
                    signer_blacklist,
                    run_injector,
                    launcher_port,
                    passthru,
                } = prepared;

                let j_jar_urls = make_string_array(env, &jar_urls)?;
                let rl_names: Vec<String> = runelite.iter().map(|(k, _)| k.clone()).collect();
                let rl_slices: Vec<&[u8]> = runelite.iter().map(|(_, v)| v.as_slice()).collect();
                let j_rl_names = make_string_array(env, &rl_names)?;
                let j_rl_bytes = make_byte_matrix(env, &rl_slices)?;
                drop(rl_names);
                drop(rl_slices);
                drop(runelite);

                let gp_names: Vec<String> = gamepack.iter().map(|(k, _)| k.clone()).collect();
                let gp_slices: Vec<&[u8]> = gamepack.iter().map(|(_, v)| v.as_slice()).collect();
                let j_gp_names = make_string_array(env, &gp_names)?;
                let j_gp_bytes = make_byte_matrix(env, &gp_slices)?;
                drop(gp_names);
                drop(gp_slices);
                drop(gamepack);

                let cert_classes: Vec<String> = certs.iter().map(|(c, _, _)| c.clone()).collect();
                let cert_urls: Vec<String> = certs.iter().map(|(_, u, _)| u.clone()).collect();
                let cert_counts: Vec<i32> = certs.iter().map(|(_, _, d)| d.len() as i32).collect();
                let cert_der_slices: Vec<&[u8]> = certs
                    .iter()
                    .flat_map(|(_, _, d)| d.iter().map(Vec::as_slice))
                    .collect();
                let j_cert_classes = make_string_array(env, &cert_classes)?;
                let j_cert_urls = make_string_array(env, &cert_urls)?;
                let j_cert_counts = vitalite_jni::transfer::new_int_array(env, &cert_counts)?;
                let j_cert_ders = make_byte_matrix(env, &cert_der_slices)?;
                drop(cert_classes);
                drop(cert_urls);
                drop(cert_counts);
                drop(cert_der_slices);
                drop(certs);
                crate::purge_allocator();

                let j_blacklist = make_string_array(env, &signer_blacklist)?;
                let j_port: JObject<'_> = match &launcher_port {
                    Some(p) => env.new_string(p)?.into(),
                    None => JObject::null(),
                };

                let prepare_res = env.call_static_method(
                    &hosted_cls,
                    jni::jni_str!("prepare"),
                    jni::jni_sig!(
                        "([Ljava/lang/String;[Ljava/lang/String;[[B[Ljava/lang/String;[[B[Ljava/lang/String;[Ljava/lang/String;[I[[B[Ljava/lang/String;ZLjava/lang/String;)I"
                    ),
                    &[
                        JValue::Object(&j_jar_urls),
                        JValue::Object(&j_rl_names),
                        JValue::Object(&j_rl_bytes),
                        JValue::Object(&j_gp_names),
                        JValue::Object(&j_gp_bytes),
                        JValue::Object(&j_cert_classes),
                        JValue::Object(&j_cert_urls),
                        JValue::Object(&j_cert_counts),
                        JValue::Object(&j_cert_ders),
                        JValue::Object(&j_blacklist),
                        JValue::Bool(run_injector),
                        JValue::Object(&j_port),
                    ],
                );
                if check_java_exception(env) {
                    return Ok(1);
                }
                let ready_port = match prepare_res {
                    Ok(v) => v.i()?,
                    Err(err) => {
                        log::err_line(&format!("Failed to invoke HostedMain.prepare: {err}"));
                        return Ok(1);
                    }
                };

                // Process model step 12: send Done ready signal before launching RuneLite.
                if ready_port >= 0 {
                    startup::ready_signal::send_ready_signal(ready_port);
                }

                let j_passthru = make_string_array(env, &passthru)?;
                let start_res = env.call_static_method(
                    &hosted_cls,
                    jni::jni_str!("start"),
                    jni::jni_sig!("([Ljava/lang/String;)V"),
                    &[JValue::Object(&j_passthru)],
                );
                if check_java_exception(env) {
                    return Ok(1);
                }
                if let Err(err) = start_res {
                    log::err_line(&format!("Failed to invoke HostedMain.start: {err}"));
                    return Ok(1);
                }

                Ok(0)
            }
        }
    });

    match res {
        Ok(code) => code,
        Err(err) => {
            log::err_line(&format!("JVM invocation error: {err}"));
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_argv_separates_j_options_and_keeps_d_in_app() {
        let split = split_argv([
            "-J-Xmx512m",
            "-Dfoo=bar",
            "-J",
            "-safeLaunch",
            "-J-Xss2m",
            "-world",
            "301",
        ]);
        assert_eq!(split.jvm_opts, vec!["-Xmx512m", "-Xss2m"]);
        assert_eq!(
            split.app_args,
            vec!["-Dfoo=bar", "-safeLaunch", "-world", "301"]
        );
        assert!(split.direct);
    }

    #[test]
    fn double_dash_safe_launch_is_not_direct() {
        let split = split_argv(["--safeLaunch", "-help"]);
        assert!(!split.direct);
        assert_eq!(split.app_args, vec!["--safeLaunch", "-help"]);
    }

    #[test]
    fn xss_parsing_last_wins_and_floor_applies() {
        assert_eq!(parse_xss_bytes(&[]), None);
        assert_eq!(
            parse_xss_bytes(&["-Xss2m".to_string(), "-Xss512k".to_string()]),
            Some(512 * 1024)
        );
        assert_eq!(
            parse_xss_bytes(&["-Xss16k".to_string()]),
            Some(STACK_SIZE_MINIMUM)
        );
        assert_eq!(
            parse_xss_bytes(&["-Xss1G".to_string()]),
            Some(1024 * 1024 * 1024)
        );
        assert_eq!(parse_xss_bytes(&["-Xss131072".to_string()]), Some(131072));
    }

    #[test]
    fn jvm_options_order_and_defaults() {
        let jar = Path::new("/tmp/VitaLite.jar");
        let opts = build_jvm_options(
            jar,
            &["-world".to_string(), "301".to_string()],
            &["-Xmx1g".to_string()],
            false,
            false,
        );
        assert_eq!(opts[0], format!("-Djava.class.path={}", jar.display()));
        assert_eq!(opts[1], "-Dvitalite.hosted=true");
        assert_eq!(opts[2], "-Dsun.java.launcher=SUN_STANDARD");
        assert_eq!(
            opts[3],
            "-Dsun.java.command=com.tonic.vitalite.Main -world 301"
        );
        assert_eq!(opts[4], "-XX:+DisableAttachMechanism");
        assert_eq!(opts.last().map(String::as_str), Some("-Xmx1g"));
        assert!(!opts.iter().any(|o| o.starts_with("-Djava.home=")));

        let direct_opts = build_jvm_options(
            jar,
            &["-safeLaunch".to_string()],
            &["-Xmx2g".to_string()],
            true,
            true,
        );
        assert!(direct_opts.contains(&"-Dvitalite.log.tee=rust".to_string()));
        assert!(direct_opts.contains(&"-Dvitalite.startup=java".to_string()));
        assert_eq!(direct_opts.last().map(String::as_str), Some("-Xmx2g"));

        // The defaults reach the VM on the direct (`-safeLaunch`) path too, ahead of user options.
        for (list, user) in [(&opts, "-Xmx1g"), (&direct_opts, "-Xmx2g")] {
            let first = list
                .iter()
                .position(|o| o == DEFAULT_CHILD_JVM_FLAGS[0])
                .expect("default flags present");
            let mut expected: Vec<&str> = DEFAULT_CHILD_JVM_FLAGS.to_vec();
            expected.push(user);
            let tail: Vec<&str> = list[first..].iter().map(String::as_str).collect();
            assert_eq!(tail, expected);
        }
    }
}
