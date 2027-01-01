mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::{copy_dir_all, fixture, new_workspace};
use just_catalog::{
    SKILL_FILE_NAME, SkillCatalog, SkillDiagnosticCode, SkillEntry, SkillLocation, SkillSourceKind,
};
use just_contracts::{Scope, ServiceError};
use just_store::SqliteStore;

#[test]
fn discovers_library_skills_and_keeps_invalid_items_in_diagnostics() {
    let library = fixture("library");
    let catalog = SkillCatalog::new(&library);
    let discovery = catalog.discover(None);
    let names: Vec<&str> = discovery.skills.iter().map(|skill| skill.name.as_str()).collect();
    assert_eq!(names, vec!["frontend", "pdf-tools", "quick-notes"]);
    assert!(discovery.diagnostics.is_empty(), "{:?}", discovery.diagnostics);
    let frontend = discovery.get("frontend").unwrap();
    assert!(frontend.description.contains("accessible"));
    assert_eq!(frontend.version.as_deref(), Some("1.0.0"));
    assert_eq!(frontend.scope, Scope::Global);
    assert_eq!(frontend.location, SkillLocation::Library);
    assert_eq!(frontend.source_kind, SkillSourceKind::Directory);
    assert!(frontend.source_dir.join("references").join("checklist.md").is_file());
    let notes = discovery.get("quick-notes").unwrap();
    assert_eq!(notes.source_kind, SkillSourceKind::Markdown);
    let pdf = discovery.get("pdf-tools").unwrap();
    assert!(pdf.description.contains("Extract text and tables"));
    let full = catalog.read_full_text(frontend).unwrap();
    assert!(full.starts_with("---") && full.contains("# Frontend"));

    // 搜索覆盖 name / description / 正文；多词 AND。
    assert_eq!(catalog.search(None, "checklist").skills.len(), 1);
    assert_eq!(catalog.search(None, "invoices PDF").skills.len(), 1);
    assert_eq!(catalog.search(None, "frontend").skills[0].name, "frontend");
    assert!(catalog.search(None, "no-such-term").skills.is_empty());

    // 无效夹具只产生 diagnostics，不影响有效项。
    let invalid = SkillCatalog::new(fixture("invalid"));
    let invalid_discovery = invalid.discover(None);
    let valid_names: Vec<&str> = invalid_discovery.skills.iter().map(|skill| skill.name.as_str()).collect();
    assert_eq!(valid_names, vec!["duplicated"]);
    let codes: Vec<SkillDiagnosticCode> =
        invalid_discovery.diagnostics.iter().map(|item| item.code).collect();
    assert!(codes.contains(&SkillDiagnosticCode::MissingDescription), "{codes:?}");
    assert!(codes.contains(&SkillDiagnosticCode::InvalidName), "{codes:?}");
    assert!(codes.contains(&SkillDiagnosticCode::DuplicateName), "{codes:?}");
    assert!(codes.contains(&SkillDiagnosticCode::MissingFrontmatter), "{codes:?}");
    assert_eq!(invalid_discovery.get("duplicated").unwrap().description, "First definition wins.");
    assert!(invalid_discovery.diagnostics.iter().all(|item| !item.message.is_empty()));
}

#[test]
fn external_roots_are_scanned_globally_and_missing_dirs_are_ignored() {
    let temp = tempfile::tempdir().expect("tempdir");
    let library = temp.path().join("library");
    fs::create_dir_all(&library).unwrap();
    let external = temp.path().join("app-skills");
    let skill_dir = external.join("release-helper");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join(SKILL_FILE_NAME),
        "---\nname: release-helper\ndescription: Helps ship a release safely.\n---\n# Release Helper\n",
    )
    .unwrap();
    let missing = temp.path().join("missing-skills");
    let catalog = SkillCatalog::new(&library)
        .with_external_root(&external, SkillLocation::AppDirectory)
        .with_external_root(&missing, SkillLocation::GlobalAgent);
    let discovery = catalog.discover(None);
    assert_eq!(discovery.skills.len(), 1);
    let skill = &discovery.skills[0];
    assert_eq!(skill.name, "release-helper");
    assert_eq!(skill.location, SkillLocation::AppDirectory);
    assert_eq!(skill.scope, Scope::Global);
    assert!(discovery.diagnostics.is_empty(), "{:?}", discovery.diagnostics);
    assert_eq!(catalog.external_roots().len(), 2);
}

#[test]
fn project_skills_require_a_trusted_workspace_and_report_duplicates() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    copy_dir_all(&fixture("project"), &project).unwrap();
    let store = SqliteStore::open(dir.path().join("store.sqlite")).unwrap();
    let workspace = new_workspace(&store, &project, "项目", false);
    let library = dir.path().join("no-library-yet");
    let catalog = SkillCatalog::new(&library);

    let untrusted = catalog.discover(Some(&workspace));
    assert!(untrusted.skills.is_empty());
    assert_eq!(
        untrusted
            .diagnostics
            .iter()
            .filter(|item| item.code == SkillDiagnosticCode::UntrustedWorkspace)
            .count(),
        2
    );
    assert!(untrusted.diagnostics.iter().all(|item| item.message.contains("尚未受信任")));

    let mut trusted = workspace.clone();
    trusted.trusted = true;
    let discovery = catalog.discover(Some(&trusted));
    let pairs: Vec<(&str, SkillLocation)> =
        discovery.skills.iter().map(|skill| (skill.name.as_str(), skill.location)).collect();
    assert_eq!(
        pairs,
        vec![("agents-review", SkillLocation::ProjectAgents), ("pi-deploy", SkillLocation::ProjectPi)]
    );
    assert_eq!(discovery.get("agents-review").unwrap().scope, Scope::Workspace(trusted.id.clone()));
    assert!(discovery.get("agents-review").unwrap().description.contains("Review repository"));
    let duplicates: Vec<&str> = discovery
        .diagnostics
        .iter()
        .filter(|item| item.code == SkillDiagnosticCode::DuplicateName)
        .map(|item| item.message.as_str())
        .collect();
    assert_eq!(duplicates.len(), 1);
    assert!(duplicates[0].contains(".pi"));
    // 项目技能使用带工作区后缀的 store 键，展示名仍是 frontmatter name。
    assert_eq!(
        discovery.get("agents-review").unwrap().capability_key(),
        format!("agents-review@{}", trusted.id)
    );
}

#[test]
fn adds_directory_markdown_and_zip_then_deletes_only_library_entries() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library");
    let catalog = SkillCatalog::new(&library);

    let source = dir.path().join("source-frontend");
    copy_dir_all(&fixture("library/frontend"), &source).unwrap();
    let added = catalog.add_directory(&source).unwrap();
    assert_eq!(added.name, "frontend");
    assert_eq!(added.location, SkillLocation::Library);
    assert!(library.join("frontend").join(SKILL_FILE_NAME).is_file());
    assert!(library.join("frontend").join("references").join("checklist.md").is_file());
    assert!(catalog.read_full_text(&added).unwrap().contains("# Frontend"));
    let conflict = catalog.add_directory(&source).unwrap_err();
    assert!(matches!(conflict, ServiceError::Conflict { .. }), "{conflict:?}");

    let note = catalog.add_markdown(&fixture("library/quick-notes.md")).unwrap();
    assert_eq!(note.name, "quick-notes");
    assert!(library.join("quick-notes.md").is_file());
    assert!(matches!(
        catalog.add_markdown(&fixture("library/quick-notes.md")).unwrap_err(),
        ServiceError::Conflict { .. }
    ));

    let zipped = catalog.add_zip(&fixture("zips/valid-skill.zip")).unwrap();
    assert_eq!(zipped.len(), 1);
    assert_eq!(zipped[0].name, "zip-skill");
    assert_eq!(zipped[0].description, "Imported from a zip archive for catalog tests.");
    assert!(library.join("zip-skill").join("notes.txt").is_file());
    assert!(catalog.read_full_text(&zipped[0]).unwrap().contains("# Zip skill"));

    // 坏 zip 与路径穿越都不改变技能库。
    let before: Vec<String> = catalog.discover(None).skills.iter().map(|skill| skill.name.clone()).collect();
    let bad = catalog.add_zip(&fixture("zips/bad.zip")).unwrap_err();
    assert!(bad.message().contains("压缩包"), "{}", bad.message());
    let slip = catalog.add_zip(&fixture("zips/zip-slip.zip")).unwrap_err();
    assert!(slip.message().contains("不安全") || slip.message().contains("路径穿越"), "{}", slip.message());
    assert!(!dir.path().join("evil.txt").exists());
    let after: Vec<String> = catalog.discover(None).skills.iter().map(|skill| skill.name.clone()).collect();
    assert_eq!(before, after);
    assert!(matches!(
        catalog.add_zip(&fixture("zips/valid-skill.zip")).unwrap_err(),
        ServiceError::Conflict { .. }
    ));

    // 删除库内技能后其他技能仍在。
    catalog.delete(&zipped[0]).unwrap();
    assert!(!library.join("zip-skill").exists());
    let remaining: Vec<String> =
        catalog.discover(None).skills.iter().map(|skill| skill.name.clone()).collect();
    assert_eq!(remaining, vec!["frontend", "quick-notes"]);

    // 项目技能来源只读，删除被拒绝。
    let project_entry = SkillEntry {
        id: "skill:project".to_string(),
        name: "agents-review".to_string(),
        description: "read only".to_string(),
        version: None,
        license: None,
        scope: Scope::Global,
        location: SkillLocation::ProjectAgents,
        source_kind: SkillSourceKind::Directory,
        source_dir: dir.path().join("project").join(".agents").join("skills").join("agents-review"),
        entry_path: dir
            .path()
            .join("project")
            .join(".agents")
            .join("skills")
            .join("agents-review")
            .join("SKILL.md"),
        model_invocable: true,
        user_invocable: true,
    };
    let denied = catalog.delete(&project_entry).unwrap_err();
    assert!(matches!(denied, ServiceError::PermissionDenied { .. }), "{denied:?}");

    // 原夹具未被改动。
    assert!(fixture("library/frontend/SKILL.md").is_file());
    assert!(fixture("library/quick-notes.md").is_file());
}

#[test]
fn add_directory_rejects_non_skill_directories() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = SkillCatalog::new(dir.path().join("library"));
    let empty = dir.path().join("empty");
    fs::create_dir_all(&empty).unwrap();
    let error = catalog.add_directory(&empty).unwrap_err();
    assert!(error.message().contains("入口说明文件"), "{}", error.message());
    let bad_md = dir.path().join("plain.md");
    fs::write(&bad_md, "# no frontmatter").unwrap();
    assert!(catalog.add_markdown(&bad_md).is_err());
}

fn write_skill_markdown(dir: &Path, file_name: &str, name: &str, description: &str) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(file_name);
    fs::write(&path, format!("---\nname: {name}\ndescription: {description}\n---\n\n# {name}\n")).unwrap();
    path
}

fn build_stored_zip(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();
    for (name, text) in entries {
        let data = text.as_bytes();
        let crc = crc32fast::hash(data);
        let local_offset = out.len() as u32;
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[test]
fn directory_and_markdown_conflicts_are_detected_in_both_directions() {
    let dir = tempfile::tempdir().unwrap();

    // 先目录 frontend/，再加同名 Markdown。
    let library = dir.path().join("library");
    let catalog = SkillCatalog::new(&library);
    let src_dir = dir.path().join("src-frontend");
    copy_dir_all(&fixture("library/frontend"), &src_dir).unwrap();
    let added = catalog.add_directory(&src_dir).unwrap();
    assert_eq!(added.name, "frontend");
    let md_conflict = write_skill_markdown(
        &dir.path().join("incoming-md"),
        "frontend.md",
        "frontend",
        "incoming markdown must conflict",
    );
    let error = catalog.add_markdown(&md_conflict).unwrap_err();
    assert!(matches!(error, ServiceError::Conflict { .. }), "{error:?}");
    assert!(!library.join("frontend.md").exists());
    let discovery = catalog.discover(None);
    assert_eq!(discovery.skills.len(), 1);
    assert_eq!(discovery.get("frontend").unwrap().description, added.description);

    // 反向：先 Markdown quick-notes.md，再加同名目录。
    let library2 = dir.path().join("library2");
    let catalog2 = SkillCatalog::new(&library2);
    let md = catalog2.add_markdown(&fixture("library/quick-notes.md")).unwrap();
    assert_eq!(md.name, "quick-notes");
    let incoming_dir = dir.path().join("incoming-quick-notes");
    write_skill_markdown(&incoming_dir, "SKILL.md", "quick-notes", "incoming directory must conflict");
    let error = catalog2.add_directory(&incoming_dir).unwrap_err();
    assert!(matches!(error, ServiceError::Conflict { .. }), "{error:?}");
    assert!(!library2.join("quick-notes").exists());
    let discovery2 = catalog2.discover(None);
    assert_eq!(discovery2.skills.len(), 1);
    assert_eq!(discovery2.get("quick-notes").unwrap().description, md.description);

    // 大小写归一（Windows 语义）：已有 Foo/ 时不能再加 foo.md；已有 BAR.MD 时不能再加 bar/。
    let library3 = dir.path().join("library3");
    let catalog3 = SkillCatalog::new(&library3);
    write_skill_markdown(&library3.join("Foo"), "SKILL.md", "foo", "upper-case directory");
    let md_conflict = write_skill_markdown(
        &dir.path().join("incoming-foo"),
        "foo.md",
        "foo",
        "must conflict with Foo directory",
    );
    let error = catalog3.add_markdown(&md_conflict).unwrap_err();
    assert!(matches!(error, ServiceError::Conflict { .. }), "{error:?}");
    assert!(!library3.join("foo.md").exists());
    write_skill_markdown(&library3, "BAR.MD", "bar", "upper-case markdown file");
    let incoming_bar = dir.path().join("incoming-bar");
    write_skill_markdown(&incoming_bar, "SKILL.md", "bar", "must conflict with BAR.MD");
    let error = catalog3.add_directory(&incoming_bar).unwrap_err();
    assert!(matches!(error, ServiceError::Conflict { .. }), "{error:?}");
    assert!(!library3.join("bar").exists());
}

#[test]
fn zip_conflicts_with_markdown_or_directory_and_is_atomic() {
    let dir = tempfile::tempdir().unwrap();

    // 先有 zip-skill.md，再导入含 zip-skill/ 的 ZIP。
    let library = dir.path().join("library");
    let catalog = SkillCatalog::new(&library);
    let existing = write_skill_markdown(
        &dir.path().join("incoming-md"),
        "zip-skill.md",
        "zip-skill",
        "existing markdown",
    );
    let md = catalog.add_markdown(&existing).unwrap();
    let error = catalog.add_zip(&fixture("zips/valid-skill.zip")).unwrap_err();
    assert!(matches!(error, ServiceError::Conflict { .. }), "{error:?}");
    assert!(!library.join("zip-skill").exists());
    assert!(!library.join("zip-skill").join("notes.txt").exists());
    let discovery = catalog.discover(None);
    assert_eq!(discovery.skills.len(), 1);
    assert_eq!(discovery.get("zip-skill").unwrap().description, md.description);

    // 反向：先导入 ZIP，再加同名 Markdown。
    let library2 = dir.path().join("library2");
    let catalog2 = SkillCatalog::new(&library2);
    let zipped = catalog2.add_zip(&fixture("zips/valid-skill.zip")).unwrap();
    assert_eq!(zipped[0].name, "zip-skill");
    let md_conflict = write_skill_markdown(
        &dir.path().join("incoming-md2"),
        "zip-skill.md",
        "zip-skill",
        "must conflict with zip directory",
    );
    let error = catalog2.add_markdown(&md_conflict).unwrap_err();
    assert!(matches!(error, ServiceError::Conflict { .. }), "{error:?}");
    assert!(!library2.join("zip-skill.md").exists());
    assert_eq!(catalog2.discover(None).skills.len(), 1);

    // 多技能 ZIP 中任一技能与库冲突：整包不落盘、无暂存残留。
    let library3 = dir.path().join("library3");
    let catalog3 = SkillCatalog::new(&library3);
    let taken = write_skill_markdown(&dir.path().join("incoming-md3"), "taken.md", "taken", "existing");
    catalog3.add_markdown(&taken).unwrap();
    let archive = build_stored_zip(&[
        ("fresh/SKILL.md", "---\nname: fresh\ndescription: fresh skill\n---\n# fresh\n"),
        ("taken/SKILL.md", "---\nname: taken\ndescription: conflicting skill\n---\n# taken\n"),
    ]);
    let zip_path = dir.path().join("multi-conflict.zip");
    fs::write(&zip_path, archive).unwrap();
    let error = catalog3.add_zip(&zip_path).unwrap_err();
    assert!(matches!(error, ServiceError::Conflict { .. }), "{error:?}");
    assert!(!library3.join("fresh").exists());
    assert!(!library3.join("taken").exists());
    let names: Vec<String> = catalog3.discover(None).skills.into_iter().map(|skill| skill.name).collect();
    assert_eq!(names, vec!["taken"]);
    let leftovers: Vec<String> = fs::read_dir(&library3)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .filter(|name| name.starts_with('.'))
        .collect();
    assert!(leftovers.is_empty(), "staging leftovers: {leftovers:?}");
}
