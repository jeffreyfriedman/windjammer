use std::fs;
use std::path::Path;

use super::new_templates;

/// Package names become the crate name: letters, digits, `-` and `_`, starting with a letter.
fn validate_package_name(name: &str) -> Result<(), String> {
    let ok = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        return Ok(());
    }
    let mut suggestion: String = name
        .trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c.to_ascii_lowercase() } else { '-' })
        .collect();
    suggestion = suggestion.trim_matches('-').to_string();
    let hint = if suggestion.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
        format!(" (try `wj new {suggestion}`)")
    } else {
        String::new()
    };
    Err(format!(
        "Invalid project name '{name}': use letters, digits, '-' and '_', starting with a letter{hint}"
    ))
}

pub fn handle_new_command(name: &str, template: &str) -> Result<(), String> {
    // Validate project name
    if name.is_empty() {
        return Err("Project name cannot be empty".to_string());
    }

    if name.contains('/') || name.contains('\\') {
        return Err("Project name cannot contain path separators".to_string());
    }

    validate_package_name(name)?;

    // Validate template
    let valid_templates = new_templates::TEMPLATE_NAMES;
    if !valid_templates.contains(&template) {
        return Err(format!(
            "Invalid template '{}'. Valid templates: {}",
            template,
            valid_templates.join(", ")
        ));
    }

    // Check if directory already exists
    if Path::new(name).exists() {
        return Err(format!("Directory '{}' already exists", name));
    }

    crate::nprintln!("Creating Windjammer project: {}", name);
    crate::nprintln!("  Template: {}", template);
    crate::nprintln!();

    // Create project from template
    create_project(name, template)?;

    crate::nprintln!();
    crate::nprintln!("✓ Project created successfully!");
    crate::nprintln!();
    crate::nprintln!("To get started:");
    crate::nprintln!("  cd {}", name);

    match template {
        "cli" | "web" => crate::nprintln!("  wj run src/main.wj"),
        "lib" => crate::nprintln!("  wj test"),
        "wasm" => {
            crate::nprintln!("  wj build --target wasm");
            crate::nprintln!("  cd www && python3 -m http.server 8000");
        }
        _ => {}
    }

    Ok(())
}

fn create_project(name: &str, template: &str) -> Result<(), String> {
    let project_path = Path::new(name);
    fs::create_dir_all(project_path.join("src"))
        .map_err(|e| format!("Failed to create project directory: {}", e))?;
    crate::nprintln!("  ✓ Created directory structure");

    // Templates are embedded in the binary: no filesystem lookup, cwd-independent.
    for (t, rel, body) in new_templates::EMBEDDED {
        if *t != template {
            continue;
        }
        let dest = project_path.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create {}: {}", parent.display(), e))?;
        }
        fs::write(&dest, body.replace("{{PROJECT_NAME}}", name))
            .map_err(|e| format!("Failed to write {}: {}", rel, e))?;
        crate::nprintln!("  ✓ Created {}", rel);
    }

    init_git_repo(name)?;
    Ok(())
}

fn init_git_repo(project_name: &str) -> Result<(), String> {
    // Check if git is available
    let git_check = crate::git::command(["--version"], None).output();

    if git_check.is_err() {
        // Git not available, skip
        return Ok(());
    }

    // Initialize git repository
    let output = crate::git::command(["init"], Some(Path::new(project_name)))
        .output()
        .map_err(|e| format!("Failed to initialize git repository: {}", e))?;

    if output.status.success() {
        crate::nprintln!("  ✓ Initialized git repository");
    }

    Ok(())
}
