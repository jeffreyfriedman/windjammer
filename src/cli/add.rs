// wj add - Add dependencies to wj.toml
use crate::config::{DependencySpec, WjConfig};
use std::path::Path;

pub fn execute(
    package: &str,
    version: Option<&str>,
    features: Option<&str>,
    path: Option<&str>,
    git: Option<&str>,
    rev: Option<&str>,
    branch: Option<&str>,
) -> anyhow::Result<()> {
    // Load wj.toml from current directory
    let wj_toml_path = Path::new("wj.toml");

    if !wj_toml_path.exists() {
        anyhow::bail!("wj.toml not found in current directory. Are you in a Windjammer project?");
    }

    if let Some(dep_path) = path {
        if !Path::new(dep_path).exists() {
            anyhow::bail!("--path {dep_path}: path not found");
        }
    }

    let mut config =
        WjConfig::load_from_file(wj_toml_path).map_err(|e| anyhow::anyhow!("{}", e))?;

    let spec = build_spec(version, features, path, git, rev, branch)?;

    // Add the dependency
    config.add_dependency(package.to_string(), spec);

    // Save wj.toml
    config
        .save_to_file(wj_toml_path)
        .map_err(|e| anyhow::anyhow!("{}", e))?;

    // Generate Cargo.toml
    let cargo_toml_content = config.to_cargo_toml();
    std::fs::write("Cargo.toml", cargo_toml_content)?;

    crate::nprintln!("✓ Added {} to wj.toml", package);
    crate::nprintln!("✓ Updated Cargo.toml");

    // Run cargo update if cargo is available
    if let Ok(output) = std::process::Command::new("cargo")
        .arg("update")
        .arg("-p")
        .arg(package)
        .output()
    {
        if output.status.success() {
            crate::nprintln!("✓ Updated Cargo.lock");
        }
    }

    Ok(())
}

/// The `wj.toml` entry for `wj add`. `--rev` and `--branch` need `--git` and exclude each other (clap enforces
/// the same rules; they are repeated here so library callers get the same errors).
pub fn build_spec(
    version: Option<&str>,
    features: Option<&str>,
    path: Option<&str>,
    git: Option<&str>,
    rev: Option<&str>,
    branch: Option<&str>,
) -> anyhow::Result<DependencySpec> {
    if git.is_none() && (rev.is_some() || branch.is_some()) {
        anyhow::bail!("--rev and --branch need --git");
    }
    if rev.is_some() && branch.is_some() {
        anyhow::bail!("--rev and --branch cannot be used together");
    }
    if git.is_some() && path.is_some() {
        anyhow::bail!("--git and --path cannot be used together");
    }
    let features_vec = features.map(|f| f.split(',').map(|s| s.trim().to_string()).collect::<Vec<String>>());
    if features_vec.is_some() || path.is_some() || git.is_some() {
        return Ok(DependencySpec::Detailed {
            version: version.map(String::from),
            features: features_vec,
            path: path.map(String::from),
            git: git.map(String::from),
            branch: branch.map(String::from),
            package: None,
            registry: None,
            rev: rev.map(String::from),
        });
    }
    Ok(match version {
        Some(v) => DependencySpec::Simple(v.to_string()),
        None => {
            // Fetch latest version from crates.io (for now, use a placeholder)
            crate::nprintln!("Warning: No version specified, using latest from crates.io");
            DependencySpec::Simple("*".to_string())
        }
    })
}
