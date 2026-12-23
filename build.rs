fn main() {
    println!("cargo:rustc-check-cfg=cfg(pd_qa)");
    println!("cargo:rerun-if-changed=pinterestDigger.rc");
    println!("cargo:rerun-if-changed=assets/pinterestDigger.ico");
    println!("cargo:rerun-if-changed=assets/LICENSE-CLIP.txt");
    println!("cargo:rerun-if-changed=native/LICENSE-onnxruntime.txt");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=native/clip.cpp");
        println!("cargo:rerun-if-changed=native/onnxruntime_c_api.h");
        cc::Build::new()
            .cpp(true)
            .file("native/clip.cpp")
            .compile("pd_clip");
        embed_resource::compile("pinterestDigger.rc", embed_resource::NONE)
            .manifest_required()
            .expect("compile Windows icon and version information");
    }
}
