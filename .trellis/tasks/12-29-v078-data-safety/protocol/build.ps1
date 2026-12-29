$ErrorActionPreference='Stop'
$native=ls "$HOME/.cargo/registry/src/*/windows_x86_64_msvc-*/lib/*.lib"|%{"-Lnative=$($_.DirectoryName)"}
$t=Join-Path $env:CARGO_TARGET_DIR 'debug'
Get-FileHash "$t/librust_lib_app.rlib"|fl
rustc --version
rustc @native actor.rs --edition 2021 -L "dependency=$t/deps" --extern "rust_lib_app=$t/librust_lib_app.rlib" -o actor.exe
exit $LASTEXITCODE
