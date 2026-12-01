fn main() {
    println!("cargo:rerun-if-changed=assets");
    embed_resource::compile("assets/rimora.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
