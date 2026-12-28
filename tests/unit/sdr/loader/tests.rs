// Ported from Rust-TETRA-Decoder 12780f6, tests/unit/sdr/loader/tests.rs.
use super::*;

#[test]
fn missing_library_is_a_clean_error_listing_candidates() {
    // The whole point of runtime loading: absence is a recoverable error
    // with a diagnosable message, never a link failure or a panic.
    let err = NativeLibrary::open(
        "libnotarealsdr",
        &[
            "libnotarealsdr.so.9",
            "libnotarealsdr.dylib",
            "notarealsdr.dll",
        ],
    )
    .expect_err("must not exist");
    let text = err.to_string();
    assert!(text.contains("libnotarealsdr"), "{text}");
    // Only this platform's file name is tried and reported.
    let (native, foreign) = if cfg!(target_os = "windows") {
        ("notarealsdr.dll", "libnotarealsdr.so.9")
    } else if cfg!(target_os = "macos") {
        ("libnotarealsdr.dylib", "notarealsdr.dll")
    } else {
        ("libnotarealsdr.so.9", "notarealsdr.dll")
    };
    assert!(text.contains(native), "{text}");
    assert!(!text.contains(foreign), "{text}");
}

#[test]
fn library_names_are_filtered_to_this_platform() {
    let linux = !cfg!(any(target_os = "windows", target_os = "macos"));
    assert_eq!(is_native_library_name("librtlsdr.so.0"), linux);
    assert_eq!(is_native_library_name("librtlsdr.so"), linux);
    assert_eq!(
        is_native_library_name("librtlsdr.dylib"),
        cfg!(target_os = "macos")
    );
    assert_eq!(
        is_native_library_name("rtlsdr.dll"),
        cfg!(target_os = "windows")
    );
    // Names without a library extension are never filtered out.
    assert!(is_native_library_name("sdrplay_api"));
}

#[test]
fn an_all_foreign_candidate_list_is_still_tried() {
    let foreign = if cfg!(target_os = "windows") {
        "libnotarealsdr.so.1"
    } else {
        "notarealsdr.dll"
    };
    let text = NativeLibrary::open("libnotarealsdr", &[foreign])
        .expect_err("must not exist")
        .to_string();
    assert!(text.contains(foreign), "{text}");
}

#[test]
fn an_empty_candidate_list_errors_rather_than_panicking() {
    assert!(NativeLibrary::open("nothing", &[]).is_err());
}

#[test]
fn bundled_soapy_drivers_are_added_to_what_was_there() {
    let root = std::env::temp_dir().join(format!("tetra-bundle-{}", std::process::id()));
    let modules = root.join("usr/lib/aarch64-linux-gnu/SoapySDR/modules0.8");
    assert_eq!(soapy_plugin_path(&root, None), None, "no bundle");
    std::fs::create_dir_all(&modules).expect("create");
    let alone = soapy_plugin_path(&root, None);
    let joined = soapy_plugin_path(&root, Some(OsStr::new("/mine:/yours")));
    std::fs::remove_dir_all(&root).expect("remove");
    assert_eq!(alone.as_deref(), Some(modules.as_os_str()));
    assert_eq!(
        joined,
        Some(format!("{}:/mine:/yours", modules.display()).into())
    );
}
