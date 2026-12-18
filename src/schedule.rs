use crate::engine::Res;
use std::{os::windows::process::CommandExt, process::Command};

const TASK: &str = "SaveReaperAutoBackup";
const LEGACY: &str = "GameSavesAutoBackup";

fn schtasks(args: &[&str]) -> Res<std::process::Output> {
    // 0x08000000 = no console window
    Ok(Command::new("schtasks").args(args).creation_flags(0x0800_0000).output()?)
}

/// Windows runs the backup, so the app does not need to stay open. 0 turns it off.
/// unit: 1 = hours, 2 = days, 3 = minutes.
pub fn apply(every: u32, unit: i32) -> Res<()> {
    // Remove the task from the app's earlier name, if it exists.
    let _ = schtasks(&["/Delete", "/TN", LEGACY, "/F"]);
    if every == 0 {
        if schtasks(&["/Query", "/TN", TASK])?.status.success() {
            let out = schtasks(&["/Delete", "/TN", TASK, "/F"])?;
            if !out.status.success() { return Err(String::from_utf8_lossy(&out.stderr).into_owned().into()); }
        }
        return Ok(());
    }
    let run = format!("\"{}\" --silent", std::env::current_exe()?.display());
    let (kind, most) = match unit { 3 => ("MINUTE", 720), 2 => ("DAILY", 365), _ => ("HOURLY", 23) };
    let n = every.clamp(if unit == 3 { 5 } else { 1 }, most).to_string();
    let out = schtasks(&["/Create", "/TN", TASK, "/TR", &run, "/SC", kind, "/MO", &n, "/F"])?;
    if !out.status.success() { return Err(String::from_utf8_lossy(&out.stderr).into_owned().into()); }
    Ok(())
}
