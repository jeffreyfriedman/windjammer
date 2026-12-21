//! Environment variable operations
//!
//! Windjammer's `std::env` module maps to these functions.

/// Get an environment variable
pub fn var(key: &str) -> Result<String, String> {
    crate::caps::env_read(key);
    std::env::var(key).map_err(|e| e.to_string())
}

/// Get an environment variable or return a default
pub fn get_or(key: &str, default: &str) -> String {
    crate::caps::env_read(key);
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

/// Get an environment variable (optional)
pub fn get(key: &str) -> Option<String> {
    crate::caps::env_read(key);
    std::env::var(key).ok()
}

/// Set an environment variable
pub fn set_var(key: &str, value: &str) {
    crate::caps::env_write(key);
    std::env::set_var(key, value);
}

/// Remove an environment variable
pub fn remove_var(key: &str) {
    crate::caps::env_write(key);
    std::env::remove_var(key);
}

/// Set an environment variable (the Windjammer name for `set_var`)
pub fn set(key: &str, value: &str) {
    set_var(key, value);
}

/// Remove an environment variable (the Windjammer name for `remove_var`)
pub fn remove(key: &str) {
    remove_var(key);
}

/// The home directory (`HOME`), when set
pub fn home_dir() -> Option<String> {
    get("HOME")
}

/// The temporary directory (`std::env::temp_dir`)
#[cfg(not(target_arch = "wasm32"))]
pub fn temp_dir() -> String {
    std::env::temp_dir().to_string_lossy().to_string()
}

/// The temporary directory: the virtual `/tmp` on wasm32, where `std::env::temp_dir` panics
#[cfg(target_arch = "wasm32")]
pub fn temp_dir() -> String {
    "/tmp".to_string()
}

/// Get all environment variables
pub fn vars() -> Vec<(String, String)> {
    crate::caps::env_read_all();
    std::env::vars().collect()
}

/// Get current working directory
pub fn current_dir() -> Result<String, String> {
    std::env::current_dir()
        .map(|p| p.to_string_lossy().to_string())
        .map_err(|e| e.to_string())
}

/// Get current executable path
pub fn current_exe() -> Result<String, String> {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .map_err(|e| e.to_string())
}

/// Get command line arguments
pub fn args() -> Vec<String> {
    std::env::args().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_set_remove_and_home_dir_names() {
        set("WINDJAMMER_TEST_SET", "x");
        assert_eq!(get("WINDJAMMER_TEST_SET").as_deref(), Some("x"));
        remove("WINDJAMMER_TEST_SET");
        assert_eq!(get("WINDJAMMER_TEST_SET"), None);
        assert_eq!(home_dir(), get("HOME"));
    }

    #[test]
    fn test_set_get_var() {
        set_var("WINDJAMMER_TEST", "hello");
        assert_eq!(var("WINDJAMMER_TEST"), Ok("hello".to_string()));
        remove_var("WINDJAMMER_TEST");
        assert!(var("WINDJAMMER_TEST").is_err());
    }

    #[test]
    fn test_temp_dir() {
        let dir = temp_dir();
        assert!(!dir.is_empty());
        assert!(std::path::Path::new(&dir).is_absolute());
    }

    #[test]
    fn test_current_dir() {
        let dir = current_dir();
        assert!(dir.is_ok());
    }

    #[test]
    fn test_args() {
        let args = args();
        assert!(!args.is_empty());
    }
}
