fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=assets/treesz.ico");
        println!("cargo:rerun-if-changed=assets/treesz.rc");
        embed_resource::compile("assets/treesz.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("failed to embed TreeSZ application icon");
    }
}
