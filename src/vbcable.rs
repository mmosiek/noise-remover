use anyhow::{Context, Result, bail};
use std::io::{self, Write};
use std::process::Command;

const VBCABLE_URL: &str = "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack45.zip";

/// Prompts the user to automatically download & install VB-Cable if no virtual audio cable is present.
/// Returns `Ok(true)` if installation was attempted (so caller should re-scan audio devices).
pub fn offer_vbcable_install() -> Result<bool> {
    println!();
    println!("  [!] No virtual audio cable detected (e.g. VB-Cable), needed for Discord / games.");
    print!("      Download and install free VB-Cable automatically? [Y/n]: ");
    io::stdout().flush()?;

    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let ans = line.trim().to_lowercase();
    if ans == "n" || ans == "no" {
        return Ok(false);
    }

    install_vbcable()?;
    Ok(true)
}

pub fn install_vbcable() -> Result<()> {
    println!();
    println!("  Downloading VB-Cable from official VB-Audio server...");

    let ps_script = format!(
        r#"
$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$tmp = Join-Path $env:TEMP 'vbcable_autoinstall'
$zip = Join-Path $tmp 'vbcable.zip'
if (Test-Path $tmp) {{ Remove-Item -Recurse -Force $tmp }}
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
Invoke-WebRequest -Uri '{VBCABLE_URL}' -OutFile $zip -UseBasicParsing
Expand-Archive -Path $zip -DestinationPath $tmp -Force
$exe = Get-ChildItem -Path $tmp -Recurse -Filter 'VBCABLE_Setup_x64.exe' | Select-Object -First 1
if (-not $exe) {{
    $exe = Get-ChildItem -Path $tmp -Recurse -Filter 'VBCABLE_Setup.exe' | Select-Object -First 1
}}
if (-not $exe) {{
    throw 'Could not find VBCABLE_Setup_x64.exe inside archive.'
}}
Write-Host '  Launching VB-Cable installer (accept UAC prompt and click Install Driver)...'
Start-Process -FilePath $exe.FullName -WorkingDirectory $exe.DirectoryName -Verb RunAs -Wait
"#
    );

    let status = Command::new("powershell")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &ps_script,
        ])
        .status()
        .context("Failed to launch PowerShell for VB-Cable installation")?;

    if !status.success() {
        bail!(
            "Automatic VB-Cable installation failed. You can download it manually at: https://vb-audio.com/Cable/"
        );
    }

    println!("  VB-Cable installer finished. Refreshing audio devices...");
    Ok(())
}
