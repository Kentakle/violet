fn main() {
    // Встраиваем логотип в violet.exe (иконка ярлыка и окна)
    println!("cargo:rerun-if-changed=assets/violet.ico");
    embed_resource::compile("assets/violet.rc", embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}
