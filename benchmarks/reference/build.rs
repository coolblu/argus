#![doc = "Limit the `FFmpeg` reference build to the hosted comparison job."]

use std::env;

fn main() -> Result<(), &'static str> {
    println!("cargo::rerun-if-env-changed=GITHUB_ACTIONS");
    println!("cargo::rerun-if-env-changed=RUNNER_ENVIRONMENT");
    if env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
        || env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
    {
        return Err("Use the native workspace. The FFmpeg reference is for GitHub-hosted CI only.");
    }
    Ok(())
}
