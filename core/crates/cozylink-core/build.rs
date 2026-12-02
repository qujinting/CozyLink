use std::path::PathBuf;

fn main() {
    // 不要求用户安装 protoc：把二进制打进构建依赖
    let protoc = protoc_bin_vendored::protoc_bin_path().expect("找不到内置 protoc");
    std::env::set_var("PROTOC", protoc);

    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let proto_dir = manifest.join("../../../protos");
    let proto = proto_dir.join("cozylink.proto");

    println!("cargo:rerun-if-changed={}", proto.display());

    prost_build::Config::new()
        .compile_protos(&[proto], &[proto_dir])
        .expect("protobuf 编译失败");
}
