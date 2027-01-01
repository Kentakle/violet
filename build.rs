fn main() {
    #[cfg(target_os = "windows")]
    {
        // Встраиваем логотип в violet.exe (иконка ярлыка и окна)
        println!("cargo:rerun-if-changed=assets/violet.ico");
        embed_resource::compile("assets/violet.rc", embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
    #[cfg(target_os = "macos")]
    {
        println!("cargo:rerun-if-changed=assets/violet-icons.ttf");
        println!("cargo:rustc-link-lib=framework=Security");
        println!("cargo:rustc-link-lib=framework=LocalAuthentication");
        println!("cargo:rustc-link-lib=framework=CoreGraphics");
        println!("cargo:rustc-link-lib=framework=ImageIO");
    }
}
