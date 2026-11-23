use jni::{
    JNIEnv,
    objects::{JClass, JString},
    sys::jstring,
};
use std::ptr;

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_orca_rustmobile_MainActivity_page(
    env: JNIEnv,
    _: JClass,
) -> jstring {
    env.new_string(super::PAGE)
        .map(JString::into_raw)
        .unwrap_or(ptr::null_mut())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_orca_rustmobile_MainActivity_request(
    mut env: JNIEnv,
    _: JClass,
    action: JString,
    value: JString,
    saved: JString,
) -> jstring {
    let result = (|| -> jni::errors::Result<jstring> {
        let action: String = env.get_string(&action)?.into();
        let value: String = env.get_string(&value)?.into();
        let saved: String = env.get_string(&saved)?.into();
        Ok(env
            .new_string(super::request(&action, &value, &saved))?
            .into_raw())
    })();
    result.unwrap_or(ptr::null_mut())
}
