//! Builds the featherdesk icon (assets/featherdesk.rc) into the exe.
fn main() {
    println!("cargo:rerun-if-changed=../../assets/featherdesk.rc");
    println!("cargo:rerun-if-changed=../../assets/featherdesk.ico");
    embed_resource::compile("../../assets/featherdesk.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("cannot build the icon resource (needs the Windows SDK's rc.exe)");
}
