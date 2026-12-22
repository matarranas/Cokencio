use crate::{
    runtime::{self, Command, Device, Paths, Platform},
    view::App,
    Error, Result,
};
use cokencio_storage::{drive::TokenVault, ingest::Clipboard};
use jni::{
    objects::{GlobalRef, JByteArray, JObject, JString, JValue},
    JNIEnv, JavaVM,
};
use std::{
    ffi::CString,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tokio::sync::mpsc;
use winit::platform::android::activity::AndroidApp;
use zeroize::Zeroizing;

const KEY_ALIAS: &str = "mx.cokencio.app.drive.refresh";
const NONCE_BYTES: usize = 12;

static RUNNING: AtomicBool = AtomicBool::new(false);
static CALLBACK: Mutex<Option<mpsc::Sender<Command>>> = Mutex::new(None);

struct Activity {
    vm: JavaVM,
    activity: GlobalRef,
}

impl Activity {
    fn new(app: &AndroidApp) -> jni::errors::Result<Self> {
        // The Java VM and Activity handles are provided by android-activity.
        let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }?;
        let activity = {
            let env = vm.attach_current_thread()?;
            // This borrow is valid for the duration of the AndroidApp reference.
            let borrowed = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
            env.new_global_ref(&borrowed)?
        };
        Ok(Self { vm, activity })
    }

    fn jni<T>(
        &self,
        call: impl FnOnce(&mut JNIEnv<'_>, &JObject<'_>) -> jni::errors::Result<T>,
    ) -> jni::errors::Result<T> {
        let mut env = self.vm.attach_current_thread()?;
        env.with_local_frame(64, |env| {
            let result = call(env, self.activity.as_obj());
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
            }
            result
        })
    }
}

struct AndroidClipboard(Arc<Activity>);

impl Clipboard for AndroidClipboard {
    fn text(&self) -> io::Result<Option<String>> {
        self.0
            .jni(|env, activity| {
                let service = env.new_string("clipboard")?;
                let clipboard = env
                    .call_method(
                        activity,
                        "getSystemService",
                        "(Ljava/lang/String;)Ljava/lang/Object;",
                        &[JValue::Object(&service)],
                    )?
                    .l()?;
                let clip = env
                    .call_method(
                        &clipboard,
                        "getPrimaryClip",
                        "()Landroid/content/ClipData;",
                        &[],
                    )?
                    .l()?;
                if clip.is_null() || env.call_method(&clip, "getItemCount", "()I", &[])?.i()? == 0 {
                    return Ok(None);
                }
                let item = env
                    .call_method(
                        &clip,
                        "getItemAt",
                        "(I)Landroid/content/ClipData$Item;",
                        &[JValue::Int(0)],
                    )?
                    .l()?;
                let text = env
                    .call_method(&item, "getText", "()Ljava/lang/CharSequence;", &[])?
                    .l()?;
                if text.is_null() {
                    return Ok(None);
                }
                let string = JString::from(
                    env.call_method(&text, "toString", "()Ljava/lang/String;", &[])?
                        .l()?,
                );
                let value: String = env.get_string(&string)?.into();
                Ok(Some(value))
            })
            .map_err(io::Error::other)
    }
}

struct AndroidDevice {
    activity: Arc<Activity>,
    clipboard: Arc<AndroidClipboard>,
    vault: Arc<AndroidTokenStore>,
}

impl Device for AndroidDevice {
    fn clipboard(&self) -> Arc<dyn Clipboard> {
        self.clipboard.clone()
    }

    fn vault(&self) -> Arc<dyn TokenVault> {
        self.vault.clone()
    }

    fn open_url(&self, url: &url::Url) -> Result<()> {
        self.activity
            .jni(|env, activity| {
                let action = env.new_string("android.intent.action.VIEW")?;
                let value = env.new_string(url.as_str())?;
                let uri = env
                    .call_static_method(
                        "android/net/Uri",
                        "parse",
                        "(Ljava/lang/String;)Landroid/net/Uri;",
                        &[JValue::Object(&value)],
                    )?
                    .l()?;
                let intent = env.new_object(
                    "android/content/Intent",
                    "(Ljava/lang/String;Landroid/net/Uri;)V",
                    &[JValue::Object(&action), JValue::Object(&uri)],
                )?;
                env.call_method(
                    activity,
                    "startActivity",
                    "(Landroid/content/Intent;)V",
                    &[JValue::Object(&intent)],
                )?;
                Ok(())
            })
            .map_err(|_| Error::Platform("No se pudo abrir el navegador de Android.".into()))
    }

    fn copy(&self, text: &str, html: Option<&str>) -> Result<()> {
        self.activity.jni(|env, activity| {
            let service = env.new_string("clipboard")?;
            let clipboard = env.call_method(activity, "getSystemService",
                "(Ljava/lang/String;)Ljava/lang/Object;", &[JValue::Object(&service)])?.l()?;
            let label = env.new_string("Cokencio")?;
            let text = env.new_string(text)?;
            let clip = if let Some(html) = html {
                let html = env.new_string(html)?;
                env.call_static_method("android/content/ClipData", "newHtmlText",
                    "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;Ljava/lang/String;)Landroid/content/ClipData;",
                    &[JValue::Object(&label), JValue::Object(&text), JValue::Object(&html)])?.l()?
            } else {
                env.call_static_method("android/content/ClipData", "newPlainText",
                    "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Landroid/content/ClipData;",
                    &[JValue::Object(&label), JValue::Object(&text)])?.l()?
            };
            env.call_method(&clipboard, "setPrimaryClip", "(Landroid/content/ClipData;)V", &[JValue::Object(&clip)])?;
            Ok(())
        }).map_err(|_| Error::Platform("No se pudo escribir en el portapapeles de Android.".into()))
    }
}

struct AndroidTokenStore {
    activity: Arc<Activity>,
    ciphertext: PathBuf,
}

impl TokenVault for AndroidTokenStore {
    fn load(&self) -> cokencio_storage::Result<Option<Zeroizing<String>>> {
        let stored = match std::fs::read(&self.ciphertext) {
            Ok(stored) => stored,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(cokencio_storage::Error::Vault),
        };
        if stored.len() <= NONCE_BYTES {
            return Err(cokencio_storage::Error::Vault);
        }
        let clear = self
            .activity
            .jni(|env, _| {
                let (iv, crypt) = stored.split_at(NONCE_BYTES);
                let key = keystore_key(env, false)?;
                let cipher = cipher(env)?;
                let nonce = env.byte_array_from_slice(iv)?;
                let parameters = env.new_object(
                    "javax/crypto/spec/GCMParameterSpec",
                    "(I[B)V",
                    &[JValue::Int(128), JValue::Object(&nonce)],
                )?;
                env.call_method(
                    &cipher,
                    "init",
                    "(ILjava/security/Key;Ljava/security/spec/AlgorithmParameterSpec;)V",
                    &[
                        JValue::Int(2),
                        JValue::Object(&key),
                        JValue::Object(&parameters),
                    ],
                )?;
                cipher_bytes(env, &cipher, crypt)
            })
            .map_err(|_| cokencio_storage::Error::Vault)?;
        String::from_utf8(clear)
            .map(Zeroizing::new)
            .map(Some)
            .map_err(|_| cokencio_storage::Error::Vault)
    }

    fn save(&self, token: &str) -> cokencio_storage::Result<()> {
        let (iv, crypt) = self
            .activity
            .jni(|env, _| {
                let key = keystore_key(env, true)?;
                let cipher = cipher(env)?;
                env.call_method(
                    &cipher,
                    "init",
                    "(ILjava/security/Key;)V",
                    &[JValue::Int(1), JValue::Object(&key)],
                )?;
                let crypt = cipher_bytes(env, &cipher, token.as_bytes())?;
                let nonce = JByteArray::from(env.call_method(&cipher, "getIV", "()[B", &[])?.l()?);
                Ok((env.convert_byte_array(&nonce)?, crypt))
            })
            .map_err(|_| cokencio_storage::Error::Vault)?;
        if iv.len() != NONCE_BYTES {
            return Err(cokencio_storage::Error::Vault);
        }
        let folder = self
            .ciphertext
            .parent()
            .ok_or(cokencio_storage::Error::Vault)?;
        let mut temp = tempfile::NamedTempFile::new_in(folder)?;
        temp.write_all(&iv)?;
        temp.write_all(&crypt)?;
        temp.as_file().sync_all()?;
        temp.persist(&self.ciphertext)
            .map_err(|error| error.error)?;
        std::fs::File::open(folder)?.sync_all()?;
        Ok(())
    }

    fn delete(&self) -> cokencio_storage::Result<()> {
        match std::fs::remove_file(&self.ciphertext) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

fn keystore_key<'a>(env: &mut JNIEnv<'a>, create: bool) -> jni::errors::Result<JObject<'a>> {
    let provider = env.new_string("AndroidKeyStore")?;
    let alias = env.new_string(KEY_ALIAS)?;
    let store = env
        .call_static_method(
            "java/security/KeyStore",
            "getInstance",
            "(Ljava/lang/String;)Ljava/security/KeyStore;",
            &[JValue::Object(&provider)],
        )?
        .l()?;
    let null = JObject::null();
    env.call_method(
        &store,
        "load",
        "(Ljava/security/KeyStore$LoadStoreParameter;)V",
        &[JValue::Object(&null)],
    )?;
    let existing = env
        .call_method(
            &store,
            "getKey",
            "(Ljava/lang/String;[C)Ljava/security/Key;",
            &[JValue::Object(&alias), JValue::Object(&null)],
        )?
        .l()?;
    if !existing.is_null() || !create {
        return Ok(existing);
    }

    let aes = env.new_string("AES")?;
    let generator = env
        .call_static_method(
            "javax/crypto/KeyGenerator",
            "getInstance",
            "(Ljava/lang/String;Ljava/lang/String;)Ljavax/crypto/KeyGenerator;",
            &[JValue::Object(&aes), JValue::Object(&provider)],
        )?
        .l()?;
    let builder_class = "android/security/keystore/KeyGenParameterSpec$Builder";
    let builder = env.new_object(
        builder_class,
        "(Ljava/lang/String;I)V",
        &[JValue::Object(&alias), JValue::Int(3)],
    )?;
    let builder_return =
        "([Ljava/lang/String;)Landroid/security/keystore/KeyGenParameterSpec$Builder;";
    for (method, value) in [
        ("setBlockModes", "GCM"),
        ("setEncryptionPaddings", "NoPadding"),
    ] {
        let value = env.new_string(value)?;
        let values = env.new_object_array(1, "java/lang/String", &value)?;
        env.call_method(&builder, method, builder_return, &[JValue::Object(&values)])?;
    }
    env.call_method(
        &builder,
        "setKeySize",
        "(I)Landroid/security/keystore/KeyGenParameterSpec$Builder;",
        &[JValue::Int(256)],
    )?;
    let specs = env
        .call_method(
            &builder,
            "build",
            "()Landroid/security/keystore/KeyGenParameterSpec;",
            &[],
        )?
        .l()?;
    env.call_method(
        &generator,
        "init",
        "(Ljava/security/spec/AlgorithmParameterSpec;)V",
        &[JValue::Object(&specs)],
    )?;
    env.call_method(&generator, "generateKey", "()Ljavax/crypto/SecretKey;", &[])?
        .l()
}

fn cipher<'a>(env: &mut JNIEnv<'a>) -> jni::errors::Result<JObject<'a>> {
    let mode = env.new_string("AES/GCM/NoPadding")?;
    env.call_static_method(
        "javax/crypto/Cipher",
        "getInstance",
        "(Ljava/lang/String;)Ljavax/crypto/Cipher;",
        &[JValue::Object(&mode)],
    )?
    .l()
}

fn cipher_bytes(
    env: &mut JNIEnv<'_>,
    cipher: &JObject<'_>,
    bytes: &[u8],
) -> jni::errors::Result<Vec<u8>> {
    let input = env.byte_array_from_slice(bytes)?;
    let output = JByteArray::from(
        env.call_method(cipher, "doFinal", "([B)[B", &[JValue::Object(&input)])?
            .l()?,
    );
    env.convert_byte_array(&output)
}

fn android_paths(app: &AndroidApp) -> Result<Paths> {
    let data = app
        .internal_data_path()
        .ok_or_else(|| Error::Platform("Android no proporcionó el directorio privado.".into()))?;
    let defaults = data.join("defaults");
    std::fs::create_dir_all(&defaults)?;
    let manager = app.asset_manager();
    for name in [
        "config.example.json",
        "catalogo_es_mx.json",
        "reglas_juego.json",
    ] {
        let c_name = CString::new(name).map_err(|error| Error::Platform(error.to_string()))?;
        let mut asset = manager
            .open(&c_name)
            .ok_or_else(|| Error::Platform(format!("La APK no contiene {name}.")))?;
        let mut output = tempfile::NamedTempFile::new_in(&defaults)?;
        io::copy(&mut asset, &mut output)?;
        output.as_file().sync_all()?;
        output
            .persist(defaults.join(Path::new(name)))
            .map_err(|error| error.error)?;
    }
    Ok(Paths { data, defaults })
}

fn forward_redirect(uri: String) {
    if let Ok(callback) = CALLBACK.lock() {
        if let Some(sender) = callback.as_ref() {
            let _ = sender.try_send(Command::DriveCallback(uri));
        }
    }
}

extern "C" {
    fn ANativeActivity_onCreate(
        activity: *mut ndk_sys::ANativeActivity,
        state: *mut std::ffi::c_void,
        state_len: usize,
    );
}

/// NativeActivity entry point selected by the Android manifest.
///
/// # Safety
///
/// The Android framework supplies a live activity and its optional saved state
/// on the framework thread. The pointers must satisfy the NativeActivity ABI.
#[no_mangle]
pub unsafe extern "C" fn cokencio_on_create(
    activity: *mut ndk_sys::ANativeActivity,
    state: *mut std::ffi::c_void,
    state_len: usize,
) {
    if activity.is_null() {
        return;
    }
    // An incoming deep link creates a short-lived Activity. Handle it before
    // starting android-activity's rendering loop and process-wide NDK context.
    if RUNNING.swap(true, Ordering::AcqRel) {
        let sender = CALLBACK.lock().ok().and_then(|value| value.clone());
        let native = unsafe { &*activity };
        let handled = (|| {
            let mut env = unsafe { JNIEnv::from_raw(native.env.cast()) }?;
            let activity = unsafe { JObject::from_raw(native.clazz.cast()) };
            let result = intercept_redirect(&mut env, &activity, sender.as_ref());
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
            }
            result
        })();
        if !handled.is_ok_and(|handled| handled) {
            unsafe { ndk_sys::ANativeActivity_finish(activity) };
        }
        return;
    }
    unsafe { ANativeActivity_onCreate(activity, state, state_len) };
}

fn intercept_redirect(
    env: &mut JNIEnv<'_>,
    activity: &JObject<'_>,
    sender: Option<&mpsc::Sender<Command>>,
) -> jni::errors::Result<bool> {
    let intent = env
        .call_method(activity, "getIntent", "()Landroid/content/Intent;", &[])?
        .l()?;
    if intent.is_null() {
        return Ok(false);
    }
    let uri = env
        .call_method(&intent, "getDataString", "()Ljava/lang/String;", &[])?
        .l()?;
    if !uri.is_null() {
        let value: String = env.get_string(&JString::from(uri))?.into();
        if let Some(sender) = sender {
            let _ = sender.try_send(Command::DriveCallback(value));
        }
    }
    // A launcher tap can also create a second Activity while the app is warm.
    // Finishing this instance reveals the task's existing Activity.
    env.call_method(activity, "finish", "()V", &[])?;
    Ok(true)
}

/// An Android Activity handling an authorized App Link can forward its intent here.
#[no_mangle]
pub extern "system" fn Java_mx_cokencio_app_CokencioActivity_nativeOAuthCallback(
    mut env: JNIEnv<'_>,
    _: JObject<'_>,
    uri: JString<'_>,
) {
    if let Ok(value) = env.get_string(&uri) {
        forward_redirect(value.into());
    }
}

#[no_mangle]
pub fn android_main(android: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default().with_max_level(log::LevelFilter::Info),
    );
    if let Err(error) = run(android) {
        log::error!("Cokencio: {error}");
    }
    RUNNING.store(false, Ordering::Release);
}

fn run(android: AndroidApp) -> Result<()> {
    let activity =
        Arc::new(Activity::new(&android).map_err(|error| Error::Platform(error.to_string()))?);
    let paths = android_paths(&android)?;
    let vault = Arc::new(AndroidTokenStore {
        activity: activity.clone(),
        ciphertext: paths.data.join("drive.oauth.enc"),
    });
    let clipboard = Arc::new(AndroidClipboard(activity.clone()));
    let device = Arc::new(AndroidDevice {
        activity,
        clipboard,
        vault,
    });
    let options = eframe::NativeOptions {
        android_app: Some(android),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Cokencio",
        options,
        Box::new(move |cc| {
            let ctx = cc.egui_ctx.clone();
            let channel = runtime::start(paths, device, Platform::Mobile, move || {
                ctx.request_repaint()
            })?;
            if let Ok(mut callback) = CALLBACK.lock() {
                *callback = Some(channel.commands.clone());
            }
            Ok(Box::new(App::new(&cc.egui_ctx, channel, true)))
        }),
    )
    .map_err(|error| Error::Graphics(error.to_string()));
    if let Ok(mut callback) = CALLBACK.lock() {
        *callback = None;
    }
    result
}
