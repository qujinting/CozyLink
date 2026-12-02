# 编译 Rust 引擎（Windows 桌面）。
#
#   .\scripts\build-native.ps1            # release
#   .\scripts\build-native.ps1 debug      # debug
#
# 不写死工具链路径：用 Get-Command 探测，找不到就提示怎么装。

param(
    [ValidateSet('release', 'debug')]
    [string]$Mode = 'release'
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Core = Join-Path $Root 'core'

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    # rustup 默认装在这里，但可能没进当前会话的 PATH
    $cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
    if (Test-Path $cargo) {
        $env:Path = "$(Split-Path $cargo);$env:Path"
    } else {
        throw ' 找不到 cargo。先装 Rust 工具链（rustup），或把它加入 PATH。'
    }
}

if ($Mode -eq 'debug') {
    cargo build --manifest-path (Join-Path $Core 'Cargo.toml') -p cozylink-ffi
} else {
    cargo build --release --manifest-path (Join-Path $Core 'Cargo.toml') -p cozylink-ffi
}

$out = Join-Path $Core "target\$Mode\cozylink_ffi.dll"
if (-not (Test-Path $out)) { throw "构建完成但没找到 $out" }
Write-Host "已生成：$out"
Write-Host '接着跑：cd app; flutter run -d windows'
