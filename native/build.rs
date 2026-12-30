fn main() {
    println!("cargo:rerun-if-changed=goymusic.rc");
    println!("cargo:rerun-if-changed=../build/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("goymusic.rc", embed_resource::NONE)
            .manifest_required()
            .expect("Не удалось встроить значок GoyMusic");
    }
}
