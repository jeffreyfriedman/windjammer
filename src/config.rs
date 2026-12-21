// Configuration file parsing for Windjammer projects (wj.toml and windjammer.toml)

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// Dependency specification (matches Cargo.toml format)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DependencySpec {
    /// Simple version string: "1.0.0"
    Simple(String),
    /// Detailed specification with features, path, git, etc.
    Detailed {
        version: Option<String>,
        features: Option<Vec<String>>,
        path: Option<String>,
        git: Option<String>,
        branch: Option<String>,
        /// Cargo `package` rename (`validate_pkg` → crate `validate_src`).
        #[serde(default)]
        package: Option<String>,
        /// Windjammer registry host (defaults to wj-registry.io).
        registry: Option<String>,
        /// Pinned git commit (`git` dependencies).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rev: Option<String>,
    },
}

/// Main Windjammer configuration (wj.toml or windjammer.toml)
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WjConfig {
    #[serde(default)]
    pub project: Option<ProjectConfig>,

    #[serde(default)]
    pub package: PackageConfig,

    #[serde(default)]
    pub sources: Option<SourcesConfig>,

    #[serde(default)]
    pub dependencies: HashMap<String, DependencySpec>,

    #[serde(default, alias = "dev-dependencies")]
    pub dev_dependencies: HashMap<String, DependencySpec>,

    /// Cargo-style profiles forwarded into generated `Cargo.toml`.
    #[serde(default)]
    pub profile: ProfileSection,

    /// `[build]`: code generation switches (`overflow_checks = false` opts hot code out of checked arithmetic).
    #[serde(default)]
    pub build: BuildSection,

    /// Backend configuration for WASM proxy (optional)
    #[serde(default)]
    pub backend: Option<BackendConfig>,

    /// Application capability declarations for the effect system (WJ-SEC-01).
    /// Declares which side-effects this application is allowed to perform.
    #[serde(default)]
    pub app_capabilities: Option<AppCapabilities>,

    /// `[module_features]`: a Cargo feature and the modules compiled only with it
    /// (`desktop = ["desktop_window", "app_docking"]` emits `#[cfg(feature = "desktop")] pub mod desktop_window;`).
    #[serde(default)]
    pub module_features: std::collections::BTreeMap<String, Vec<String>>,
}

/// The modules a project gates behind Cargo features (`[module_features]` of its `wj.toml`), by module name.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModuleFeatures {
    by_module: std::collections::BTreeMap<String, String>,
}

impl ModuleFeatures {
    /// The `[module_features]` table of a configuration.
    pub fn from_config(cfg: &WjConfig) -> Self {
        let mut by_module = std::collections::BTreeMap::new();
        for (feature, modules) in &cfg.module_features {
            for m in modules {
                by_module.insert(m.clone(), feature.clone());
            }
        }
        Self { by_module }
    }

    /// The table of the nearest `wj.toml` at or above `dir` (none when no `wj.toml` is found or it does not parse).
    pub fn near(dir: &Path) -> Self {
        let start = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        for d in start.ancestors() {
            let candidate = d.join("wj.toml");
            if candidate.is_file() {
                return WjConfig::load_from_file(&candidate).map(|c| Self::from_config(&c)).unwrap_or_default();
            }
        }
        Self::default()
    }

    /// The Cargo feature that gates `module`, if the project declares one.
    pub fn feature_for(&self, module: &str) -> Option<&str> {
        self.by_module.get(module).map(String::as_str)
    }

    /// `#[cfg(feature = "..")]` and a newline for a gated module, or nothing.
    pub fn cfg_line(&self, module: &str) -> String {
        self.feature_for(module).map(|f| format!("#[cfg(feature = \"{f}\")]\n")).unwrap_or_default()
    }
}

/// `[build]` section in `wj.toml`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BuildSection {
    /// Integer arithmetic panics on overflow in release builds too (the spec). `false` turns it off.
    #[serde(default)]
    pub overflow_checks: Option<bool>,
}

/// `[profile.*]` section in `wj.toml`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProfileSection {
    #[serde(default)]
    pub release: ReleaseProfile,
}

/// Release profile settings written into generated Cargo.toml.
/// Defaults: `opt-level = 3`; `lto` unset means automatic: on when the project depends on other Windjammer packages
/// (cross-crate hot paths), off otherwise (docs/economics/RESULTS.md C4: for a single crate, fat LTO costs about 7x the
/// incremental release-build CPU for about 1% run time and 14% size). `lto = true` / `false` in `[profile.release]`
/// decides explicitly.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseProfile {
    #[serde(default = "default_opt_level", rename = "opt-level")]
    pub opt_level: OptLevel,
    #[serde(default)]
    pub lto: Option<bool>,
    #[serde(default, rename = "codegen-units")]
    pub codegen_units: Option<u32>,
    #[serde(default, rename = "overflow-checks")]
    pub overflow_checks: Option<bool>,
}

impl Default for ReleaseProfile {
    fn default() -> Self {
        Self {
            opt_level: default_opt_level(),
            lto: None,
            codegen_units: None,
            overflow_checks: None,
        }
    }
}

fn default_opt_level() -> OptLevel {
    OptLevel::Int(3)
}


/// Cargo `opt-level` accepts integers (`0`–`3`) or strings (`"s"` / `"z"`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OptLevel {
    Int(u8),
    Str(String),
}

impl OptLevel {
    pub fn to_toml_value(&self) -> String {
        match self {
            OptLevel::Int(n) => n.to_string(),
            OptLevel::Str(s) => format!("\"{}\"", s),
        }
    }
}

impl WjConfig {
    /// The `[profile.release]` block of the generated `Cargo.toml`. Overflow checks are on unless the
    /// project (`[build] overflow_checks = false`, `[profile.release] overflow-checks = false`) or the
    /// command line (`--unchecked-arithmetic`) turns them off: a release binary panics on overflow exactly
    /// like a debug build and the interpreter (SPEC-NUM-002).
    pub fn release_profile_section(&self, unchecked_arithmetic: bool, manifest_dir: Option<&std::path::Path>) -> String {
        let flag = unchecked_arithmetic.then_some(false);
        let checks = flag.or(self.build.overflow_checks).or(self.profile.release.overflow_checks).unwrap_or(true);
        let lto = self.profile.release.lto.unwrap_or_else(|| self.has_windjammer_package_dependencies(manifest_dir));
        self.profile.release.render(checks, lto)
    }

    /// The project depends on another Windjammer package (a path dependency whose directory has a `wj.toml`, or a
    /// registry package): the case where cross-crate LTO can pay. `base` resolves relative paths (the manifest's
    /// directory; `None` = the current directory).
    pub fn has_windjammer_package_dependencies(&self, base: Option<&std::path::Path>) -> bool {
        self.dependencies.values().any(|spec| match spec {
            DependencySpec::Detailed { path: Some(p), .. } => {
                let dir = std::path::Path::new(p);
                let dir = if dir.is_absolute() { dir.to_path_buf() } else { base.unwrap_or(std::path::Path::new(".")).join(dir) };
                dir.join("wj.toml").is_file()
            }
            DependencySpec::Detailed { registry: Some(_), .. } => true,
            _ => false,
        })
    }
}

impl ReleaseProfile {
    fn render(&self, overflow_checks: bool, lto: bool) -> String {
        let mut lines = vec![
            "[profile.release]".to_string(),
            format!("opt-level = {}", self.opt_level.to_toml_value()),
            format!("lto = {}", lto),
            format!("overflow-checks = {overflow_checks}"),
        ];
        if let Some(units) = self.codegen_units {
            lines.push(format!("codegen-units = {}", units));
        }
        lines.push(String::new());
        lines.join("\n")
    }
}

/// Project metadata (for windjammer.toml)
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProjectConfig {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
}

/// Package metadata (for wj.toml)
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PackageConfig {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub edition: String,
}

/// Source configuration
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SourcesConfig {
    /// Source roots - directories where compiler looks for modules
    /// e.g., ["game_core/src", "lib/src"]
    #[serde(default)]
    pub roots: Vec<String>,
}

/// Backend proxy configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendConfig {
    pub url: String,
    #[serde(default)]
    pub api_key: Option<String>,
}

/// Application capability declarations (WJ-SEC-01).
///
/// Declares which side-effects this application is allowed to perform.
/// The compiler verifies at build time that all code paths stay within
/// these declared capabilities.
///
/// Example `wj.toml`:
/// ```toml
/// [app_capabilities]
/// allow = ["fs_read", "fs_write", "net_egress"]
/// deny = ["process_spawn"]
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AppCapabilities {
    /// Effects this application is allowed to perform.
    #[serde(default)]
    pub allow: Vec<String>,
    /// Effects explicitly denied (takes precedence over allow).
    #[serde(default)]
    pub deny: Vec<String>,
}

impl AppCapabilities {
    /// Convert the declared capability strings to an `EffectSet`.
    pub fn to_effect_set(&self) -> crate::ir::safety_type::EffectSet {
        use crate::ir::safety_type::EffectSet;
        let mut set = EffectSet::pure();
        for cap in &self.allow {
            if let Some(effect) = parse_effect_name(cap) {
                set.insert(effect);
            }
        }
        set
    }

}

/// Parse a capability name string into an `Effect`.
fn parse_effect_name(name: &str) -> Option<crate::ir::safety_type::Effect> {
    use crate::ir::safety_type::Effect;
    match name {
        "fs_read" | "filesystem_read" => Some(Effect::FsRead),
        "fs_write" | "filesystem_write" => Some(Effect::FsWrite),
        "net_egress" | "network_egress" | "network" => Some(Effect::NetEgress),
        "net_ingress" | "network_ingress" => Some(Effect::NetIngress),
        "process_spawn" | "process" => Some(Effect::ProcessSpawn),
        "env_read" | "environment_read" => Some(Effect::EnvRead),
        "env_write" | "environment_write" => Some(Effect::EnvWrite),
        "ffi" => Some(Effect::Ffi),
        other => Some(Effect::Custom(other.to_string())),
    }
}

impl WjConfig {
    /// Load configuration from a file
    pub fn load_from_file(path: &Path) -> Result<Self, String> {
        let content = fs::read_to_string(path)
            .map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;

        toml::from_str(&content).map_err(|e| format!("Failed to parse {}: {}", path.display(), e))
    }

    /// Save configuration to a file
    pub fn save_to_file(&self, path: &Path) -> Result<(), String> {
        let content = toml::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize config: {}", e))?;

        fs::write(path, content).map_err(|e| format!("Failed to write {}: {}", path.display(), e))
    }

    /// Add a dependency
    pub fn add_dependency(&mut self, name: String, spec: DependencySpec) {
        self.dependencies.insert(name, spec);
    }

    /// Remove a dependency
    pub fn remove_dependency(&mut self, name: &str) -> bool {
        self.dependencies.remove(name).is_some()
    }

    /// Convert to Cargo.toml format
    pub fn to_cargo_toml(&self) -> String {
        let mut output = String::new();

        // Package section
        output.push_str("[package]\n");
        output.push_str(&format!("name = \"{}\"\n", self.package.name));
        output.push_str(&format!("version = \"{}\"\n", self.package.version));
        output.push_str(&format!(
            "edition = \"{}\"\n",
            if self.package.edition.is_empty() {
                "2021"
            } else {
                &self.package.edition
            }
        ));

        if !self.package.authors.is_empty() {
            output.push_str(&format!("authors = {:?}\n", self.package.authors));
        }

        output.push('\n');

        // Dependencies
        if !self.dependencies.is_empty() {
            output.push_str("[dependencies]\n");
            for (name, spec) in &self.dependencies {
                match spec {
                    DependencySpec::Simple(version) => {
                        output.push_str(&format!("{} = \"{}\"\n", name, version));
                    }
                    DependencySpec::Detailed {
                        version,
                        features,
                        path,
                        git,
                        branch,
                        package,
                        registry: _,
                        rev,
                    } => {
                        output.push_str(&format!("{} = {{ ", name));
                        let mut parts = Vec::new();

                        if let Some(v) = version {
                            parts.push(format!("version = \"{}\"", v));
                        }
                        if let Some(f) = features {
                            parts.push(format!("features = {:?}", f));
                        }
                        if let Some(p) = path {
                            parts.push(format!("path = \"{}\"", p));
                        }
                        if let Some(g) = git {
                            parts.push(format!("git = \"{}\"", g));
                        }
                        if let Some(b) = branch {
                            parts.push(format!("branch = \"{}\"", b));
                        }
                        if let Some(r) = rev {
                            parts.push(format!("rev = \"{}\"", r));
                        }
                        if let Some(pkg) = package {
                            parts.push(format!("package = \"{}\"", pkg));
                        }

                        output.push_str(&parts.join(", "));
                        output.push_str(" }\n");
                    }
                }
            }
            output.push('\n');
        }

        // Dev dependencies
        if !self.dev_dependencies.is_empty() {
            output.push_str("[dev-dependencies]\n");
            for (name, spec) in &self.dev_dependencies {
                match spec {
                    DependencySpec::Simple(version) => {
                        output.push_str(&format!("{} = \"{}\"\n", name, version));
                    }
                    DependencySpec::Detailed {
                        version,
                        features,
                        path,
                        git,
                        branch,
                        package,
                        registry: _,
                        rev,
                    } => {
                        output.push_str(&format!("{} = {{ ", name));
                        let mut parts = Vec::new();

                        if let Some(v) = version {
                            parts.push(format!("version = \"{}\"", v));
                        }
                        if let Some(f) = features {
                            parts.push(format!("features = {:?}", f));
                        }
                        if let Some(p) = path {
                            parts.push(format!("path = \"{}\"", p));
                        }
                        if let Some(g) = git {
                            parts.push(format!("git = \"{}\"", g));
                        }
                        if let Some(b) = branch {
                            parts.push(format!("branch = \"{}\"", b));
                        }
                        if let Some(r) = rev {
                            parts.push(format!("rev = \"{}\"", r));
                        }
                        if let Some(pkg) = package {
                            parts.push(format!("package = \"{}\"", pkg));
                        }

                        output.push_str(&parts.join(", "));
                        output.push_str(" }\n");
                    }
                }
            }
        }

        output
    }
}

/// Windjammer project configuration (windjammer.toml) - for runtime settings
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WindjammerConfig {
    /// Backend configuration for WASM proxy
    #[serde(default)]
    pub backend: Option<BackendConfig>,

    /// Custom key-value pairs
    #[serde(flatten)]
    pub custom: HashMap<String, toml::Value>,
}

impl WindjammerConfig {
    /// Load from a file
    pub fn load(path: &Path) -> Result<Self, String> {
        let content = fs::read_to_string(path)
            .map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;

        toml::from_str(&content).map_err(|e| format!("Failed to parse {}: {}", path.display(), e))
    }

}

#[cfg(test)]
mod module_features_tests {
    use super::{ModuleFeatures, WjConfig};

    /// `[module_features]` maps each listed module to its Cargo feature; unlisted modules have none.
    #[test]
    fn module_features_come_from_the_declaration() {
        let cfg: WjConfig = toml::from_str("[package]\nname = \"p\"\n\n[module_features]\ndesktop = [\"desktop_window\", \"app_docking\"]\n").unwrap();
        let f = ModuleFeatures::from_config(&cfg);
        assert_eq!(f.feature_for("app_docking"), Some("desktop"));
        assert_eq!(f.cfg_line("desktop_window"), "#[cfg(feature = \"desktop\")]\n");
        assert_eq!(f.feature_for("desktop_other"), None);
        assert_eq!(f.cfg_line("button"), "");
    }
}
