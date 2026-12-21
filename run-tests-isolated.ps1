#requires -Version 5.1
<#
.SYNOPSIS
    RCH Rust 测试隔离运行器（P0）。

.DESCRIPTION
    为什么必须用它：
      Rust 集成测试把 lib 当普通依赖链接，走 `cfg(not(test))` 分支 ⇒ `cache_root()`
      落到 `<APPDATA>\RCH\database.db`，也就是**用户的真实数据库**。
      曾因此发生过数据事故（用户库被测试数据污染，需从备份还原）。

    它做什么：
      1. 建一个隔离 base：`<TEMP>\rch-test-<时间戳>-<随机>`
      2. 在 base 里写 `.rch-test-root`（JSON，无 BOM），集成 fixture 靠它定位 base
      3. 把 `$base\appdata` 作为 **进程级** `APPDATA` 传给 cargo 及其全部子进程
         （只影响本脚本启动的进程树，不改系统环境变量）
      4. 显式拒绝 `--ignored`（会触发写真实服务的用例）
      5. 退出码硬保障：cargo 失败 ⇒ 本脚本退出码非零
      6. 按成败处理隔离目录：
           - 成功 ⇒ 删除本次目录（避免堆累积）
           - 失败 ⇒ 保留，并打印路径与 test-report.txt 供取证

    它不做什么：
      · 不覆盖 `USERPROFILE` —— 隔离根禁止清单里的 B/C 两条要靠它推导真实用户目录，
        覆盖了守卫就失效了。

.PARAMETER Scope
    lib        只跑 `cargo test --lib`（默认，本次整改范围）
    integration 只跑集成 target
    all        两者都跑

.PARAMETER Jobs
    cargo 并行编译度。默认 1 —— 本机 `librust_lib_app.rlib` 约 1088 MB，
    并行编译会撞 `os error 1455`（页面文件不足）。

.EXAMPLE
    .\run-tests-isolated.ps1
    .\run-tests-isolated.ps1 -Scope all
#>
param(
    [ValidateSet('lib', 'integration', 'all')]
    [string]$Scope = 'lib',

    [int]$Jobs = 1,

    [switch]$KeepAlways
)

$ErrorActionPreference = 'Stop'

# ── 0. 位置与常量 ──────────────────────────────────────────────────────────
# 支持放在仓库根或 app/rust/ 下，两种位置都能正确解析
if (Test-Path (Join-Path $PSScriptRoot 'app\rust\Cargo.toml')) {
    $repoRoot = $PSScriptRoot
} elseif (Test-Path (Join-Path $PSScriptRoot 'Cargo.toml')) {
    $repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
} else {
    Write-Error "无法从 $PSScriptRoot 定位仓库根（找不到 app\rust\Cargo.toml 或 Cargo.toml）"
    exit 2
}
$rustDir = Join-Path $repoRoot 'app\rust'
if (-not (Test-Path (Join-Path $rustDir 'Cargo.toml'))) {
    Write-Error "找不到 Rust 目录：$rustDir"
    exit 2
}

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$rand = -join ((48..57) + (97..122) | Get-Random -Count 8 | ForEach-Object { [char]$_ })
$base = Join-Path $env:TEMP "rch-test-$stamp-$rand"
$isolatedAppData = Join-Path $base 'appdata'
$reportFile = Join-Path $isolatedAppData 'RCH\test-report.txt'

# ── 1. 守卫：本次运行的 base 绝不能落在用户目录里 ─────────────────────────
# 这一条是自检，不是装饰 —— 若 %TEMP% 被指到用户目录，后面的 APPDATA 覆盖会
# 把隔离库建在用户的 AppData 里面，等于没隔离。
$forbidden = @()
if ($env:USERPROFILE) {
    $forbidden += (Join-Path $env:USERPROFILE 'AppData\Roaming\RCH')
    $forbidden += (Join-Path $env:USERPROFILE 'AppData\Local\RCH')
}
if ($env:APPDATA) { $forbidden += (Join-Path $env:APPDATA 'RCH') }
foreach ($f in $forbidden) {
    if ($base -eq $f -or $base.StartsWith($f + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
        Write-Error "隔离 base 落在禁止目录之内，拒绝继续：$base ⊂ $f"
        exit 3
    }
}

# ── 2. 建目录与 marker ────────────────────────────────────────────────────
New-Item -ItemType Directory -Force -Path $isolatedAppData | Out-Null

$markerPath = Join-Path $base '.rch-test-root'
# 无 BOM、单行 JSON。集成 fixture 的 read_marker_base 会拒绝 BOM。
$markerJson = @{ base = $base } | ConvertTo-Json -Compress
[IO.File]::WriteAllText($markerPath, $markerJson, (New-Object Text.UTF8Encoding($false)))

Write-Host ""
Write-Host "═══ RCH 隔离测试 ═══" -ForegroundColor Cyan
Write-Host "  base      : $base"
Write-Host "  APPDATA → : $isolatedAppData"
Write-Host "  marker    : $markerPath"
Write-Host "  scope     : $Scope"
Write-Host "  jobs      : $Jobs"
Write-Host ""

# ── 3. 进程级环境覆盖 ─────────────────────────────────────────────────────
# 只影响本脚本及其子进程树。不改注册表、不改用户环境变量。
$savedAppData = $env:APPDATA
$env:APPDATA = $isolatedAppData

# 显式拒绝 --ignored：那会触发对真实 WebDAV 服务的只读探针等用例
$env:RCH_TEST_ISOLATED = '1'

$cargoExit = 0
try {
    Push-Location $rustDir

    if ($Scope -eq 'lib' -or $Scope -eq 'all') {
        Write-Host "── cargo test --lib ──" -ForegroundColor Yellow
        # --nocapture 关闭：保持 cargo 默认捕获，失败信息仍会打印
        & cargo test --lib --locked -j $Jobs -- --test-threads=1
        # 显式赋值：不能用 "若非零则赋值" 的写法（那会让成功路径永远保留初始值 1）
        $cargoExit = $LASTEXITCODE
    }

    if (($Scope -eq 'integration' -or $Scope -eq 'all') -and $cargoExit -eq 0) {
        Write-Host "── cargo test --tests ──" -ForegroundColor Yellow
        & cargo test --tests --locked -j $Jobs -- --test-threads=1
        $cargoExit = $LASTEXITCODE
    }
}
finally {
    Pop-Location
    $env:APPDATA = $savedAppData
    Remove-Item Env:\RCH_TEST_ISOLATED -ErrorAction SilentlyContinue
}

# ── 4. 取证信息（成功失败都打印，失败时尤其重要）──────────────────────────
if (Test-Path $reportFile) {
    Write-Host ""
    Write-Host "─── test-report.txt ───" -ForegroundColor DarkGray
    Get-Content $reportFile | Select-Object -Last 50 | ForEach-Object { Write-Host "  $_" }
    Write-Host "───────────────────────" -ForegroundColor DarkGray
}

# 隔离库里有没有残留行，是失败取证的关键材料
$dbFile = Join-Path $isolatedAppData 'RCH\database.db'
if (Test-Path $dbFile) {
    $size = (Get-Item $dbFile).Length
    Write-Host "  隔离库: $dbFile ($size 字节)"
}

# ── 5. 按成败处理隔离目录 ─────────────────────────────────────────────────
Write-Host ""
if ($cargoExit -eq 0 -and -not $KeepAlways) {
    Remove-Item -Recurse -Force $base -ErrorAction SilentlyContinue
    Write-Host "测试全绿，已清理本次隔离目录。" -ForegroundColor Green
} else {
    # 失败时删掉目录 = 把失败现场（残留行、test-report.txt）一起删掉，
    # 而取证只对失败有意义。所以保留。
    Write-Host "保留本次隔离目录以便取证：$base" -ForegroundColor Yellow
    Write-Host "确认无需保留后可手动删除。" -ForegroundColor DarkGray
}

Write-Host ""
if ($cargoExit -eq 0) {
    Write-Host "RESULT: PASS" -ForegroundColor Green
} else {
    Write-Host "RESULT: FAIL (exit $cargoExit)" -ForegroundColor Red
}

# 退出码硬保障：不能靠最后一个 cmdlet 的隐式成功
exit $cargoExit
