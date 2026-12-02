//! protobuf 生成代码入口。
//!
//! 由 `build.rs` 调用内置 protoc 生成，产物在 OUT_DIR 下。
//! 包名 cozylink.v1 → 这里手动包一层模块，保持 `proto::v1::Frame` 的清晰路径。

pub mod v1 {
    include!(concat!(env!("OUT_DIR"), "/cozylink.v1.rs"));
}
