//! Obsidian wiki links: `[[note]]`, `[[folder/note|alias]]`, `[[note#Heading]]`,
//! `[[#Heading]]`, image embeds `![[image.png]]` and note embeds `![[Note]]` (the box
//! with the content is made in `embed.rs`).
//!
//! Privacy: when a page opens, the viewer does **not** list any folder. It only checks
//! whether a few exact files exist ([`Resolver`]): a relative path, the note folder,
//! the vault root and Obsidian's attachment folder. A link that is not found there
//! stays a wiki link (`data-wikilink`, shown faded). Only when the user clicks such a
//! link does the viewer search the vault ([`search`], [`VaultIndex`]).
//!
//! A resolved link becomes a normal link (or image) to the page URL of the file, so
//! that clicks work like any other link.

use std::fs;
use std::path::{Component, Path, PathBuf};

use comrak::Anchorizer;
use comrak::nodes::{AstNode, NodeHtmlBlock, NodeLink, NodeValue};

use crate::embed::{self, Embed};
use crate::obsidian_vaults;
use crate::page::is_markdown_file;
use crate::render::RenderEnv;
use crate::site::media_type;

/// The click search stops after this many files, so that a huge folder cannot block
/// the viewer.
pub const MAX_INDEX_FILES: usize = 50_000;

/// Resolves the wiki links of a parsed document with direct checks only.
///
/// A found note embed (`![[Note]]`) becomes a box with the content of the note (see
/// `embed.rs`), if the page has embed state; otherwise it is a link.
pub fn resolve<'a>(root: &'a AstNode<'a>, env: &RenderEnv<'_>) {
    let links: Vec<_> = root
        .descendants()
        .filter(|node| matches!(node.data().value, NodeValue::WikiLink(_)))
        .collect();
    if links.is_empty() {
        return;
    }
    let Some(resolver) = env
        .document
        .and_then(|document| Resolver::new(env.vault, document))
    else {
        return;
    };
    let mut boxes = Vec::new();
    for node in links {
        let (url, embed) = match &node.data().value {
            NodeValue::WikiLink(link) => (link.url.clone(), link.embed),
            _ => continue,
        };
        let target = Target::parse(&url);
        if embed && let Some(html) = note_embed(node, &url, &target, &resolver, env) {
            replace_with_html(node, html);
            boxes.extend(node.parent());
            continue;
        }
        match resolved(&target, embed, &resolver, env) {
            Some(value) => node.data_mut().value = value,
            None => log::debug!("wiki link not found by direct checks: {url}"),
        }
    }
    for paragraph in boxes {
        merge_boxes(paragraph);
    }
}

/// The box for a note embed (`![[Note]]`, `![[Note#Heading|alias]]`), or `None` if the
/// target is not a found Markdown note or note embeds are off.
fn note_embed<'a>(
    node: &'a AstNode<'a>,
    url: &str,
    target: &Target<'_>,
    resolver: &Resolver,
    env: &RenderEnv<'_>,
) -> Option<String> {
    if target.name.is_empty() || !is_markdown_file(Path::new(&wanted_file(target.name))) {
        return None;
    }
    // Not at the exact places: the vault search of `embed.rs` (with its privacy rules).
    let file = resolver
        .find(target.name)
        .or_else(|| embed::find_in_vault(target.name, env))?;
    let url_path = env.site?.url_path_of(&file)?;
    // Without `|alias`, comrak gives the target as the text of the link. Then the
    // title is the note name without its folder, as in Obsidian.
    let text = embed::text_of(node);
    let title = if !text.trim().is_empty() && text.trim() != url.trim() {
        text.trim().to_owned()
    } else {
        let name = file
            .file_stem()
            .map_or_else(|| target.name.into(), |stem| stem.to_string_lossy());
        match target.heading {
            Some(heading) => format!("{name} \u{203a} {heading}"),
            None => name.into_owned(),
        }
    };
    embed::note_box(
        &Embed {
            file: &file,
            url_path: &url_path,
            heading: target.heading,
            title: &title,
        },
        env,
    )
}

/// Replaces a wiki link node (and its text) with raw HTML.
fn replace_with_html<'a>(node: &'a AstNode<'a>, html: String) {
    for child in node.children().collect::<Vec<_>>() {
        child.detach();
    }
    node.data_mut().value = NodeValue::HtmlInline(html);
}

/// Makes a paragraph that has only embed boxes and line breaks one HTML block, because
/// a box (`<div>`) inside `<p>` is not valid HTML: the browser would end the paragraph
/// at the box and add an empty paragraph after it. A paragraph with other text stays.
fn merge_boxes<'a>(paragraph: &'a AstNode<'a>) {
    if !matches!(paragraph.data().value, NodeValue::Paragraph) {
        return;
    }
    let mut html = String::new();
    for child in paragraph.children() {
        match &child.data().value {
            NodeValue::HtmlInline(literal)
                if literal.starts_with(&format!("<div class=\"{}", embed::BOX_CLASS)) =>
            {
                html.push_str(literal);
            }
            NodeValue::SoftBreak | NodeValue::LineBreak => {}
            NodeValue::Text(text) if text.trim().is_empty() => {}
            _ => return,
        }
    }
    for child in paragraph.children().collect::<Vec<_>>() {
        child.detach();
    }
    // comrak 1.x payloads are `#[non_exhaustive]`: no struct literal, but `Default` and
    // public fields work (also in 0.59).
    let mut block = NodeHtmlBlock::default();
    // Type 6 is a block of known HTML tags such as <div>, as CommonMark defines it.
    block.block_type = 6;
    block.literal = html;
    paragraph.data_mut().value = NodeValue::HtmlBlock(block);
}

/// The result of a click on an unresolved wiki link.
#[derive(Debug, PartialEq, Eq)]
pub struct Found {
    /// The file that the link names.
    pub file: PathBuf,
    /// The heading id, if the link names a heading.
    pub fragment: Option<String>,
}

/// Searches the vault (or the document folder) for a wiki link target. Only for a
/// click of the user: this lists the files of the vault.
pub fn search(vault: Option<&Path>, document: &Path, target: &str) -> Option<Found> {
    let target = Target::parse(target);
    if target.name.is_empty() {
        return None;
    }
    let resolver = Resolver::new(vault, document)?;
    let file = resolver.find(target.name).or_else(|| {
        let from = folder_in_vault(&resolver.vault, document);
        VaultIndex::build(&resolver.vault, MAX_INDEX_FILES).find(target.name, from.as_deref())
    })?;
    Some(Found {
        file,
        fragment: target.heading.map(slug),
    })
}

/// The new node for a wiki link, or `None` if the target is not found.
fn resolved(
    target: &Target<'_>,
    embed: bool,
    resolver: &Resolver,
    env: &RenderEnv<'_>,
) -> Option<NodeValue> {
    // [[#Heading]]: a heading in the same note.
    if target.name.is_empty() {
        return target
            .heading
            .map(|heading| link(format!("#{}", slug(heading))));
    }
    let file = resolver.find(target.name)?;
    let url_path = env.site?.url_path_of(&file)?;
    if embed && media_type(&file).is_some() {
        // The children of the wiki link (its text) become the alt text.
        return Some(NodeValue::Image(Box::new(link_target(url_path))));
    }
    let url = match target.heading {
        Some(heading) => format!("{url_path}#{}", slug(heading)),
        None => url_path,
    };
    Some(link(url))
}

/// A normal Markdown link node (without a title).
fn link(url: String) -> NodeValue {
    NodeValue::Link(Box::new(link_target(url)))
}

/// The target of a link or an image, without a title.
///
/// comrak 1.x payloads are `#[non_exhaustive]`: no struct literal, but `Default` and
/// public fields work (also in 0.59).
fn link_target(url: String) -> NodeLink {
    let mut target = NodeLink::default();
    target.url = url;
    target
}

/// The heading id that comrak gives a heading (GitHub rules), without a number suffix.
pub(crate) fn slug(heading: &str) -> String {
    Anchorizer::new().anchorize(heading)
}

/// The parts of a wiki link target: `name#heading`.
#[derive(Debug, PartialEq, Eq)]
struct Target<'a> {
    /// The note or file name before `#`, trimmed. Empty for `[[#Heading]]`.
    name: &'a str,
    /// The last heading of `#h1#h2`. `None` for block references (`#^id`), which are
    /// not supported: the note opens at the top.
    heading: Option<&'a str>,
}

impl<'a> Target<'a> {
    /// Splits a wiki link target (the part before `|`) into name and heading.
    fn parse(url: &'a str) -> Target<'a> {
        let (name, heading) = match url.split_once('#') {
            Some((name, rest)) => (name, rest.rsplit('#').next()),
            None => (url, None),
        };
        Target {
            name: name.trim(),
            heading: heading
                .map(str::trim)
                .filter(|heading| !heading.is_empty() && !heading.starts_with('^')),
        }
    }
}

/// Finds wiki link targets with direct checks only: no folder is listed.
#[derive(Debug)]
pub struct Resolver {
    /// The vault root, or the document folder outside a vault.
    vault: PathBuf,
    /// The folder of the current note.
    note_dir: PathBuf,
    /// Obsidian's attachment folder setting (`attachmentFolderPath`), if any.
    attachments: Option<String>,
}

impl Resolver {
    /// A resolver for links in `document`. Outside a vault, the document folder is the
    /// root. Reads only Obsidian's `app.json` (for the attachment folder), no folder list.
    pub fn new(vault: Option<&Path>, document: &Path) -> Option<Resolver> {
        let note_dir = document.parent()?.to_path_buf();
        let vault = vault.map_or_else(|| note_dir.clone(), Path::to_path_buf);
        let attachments = fs::read_to_string(vault.join(".obsidian").join("app.json"))
            .ok()
            .and_then(|json| {
                obsidian_vaults::string_values(&json, "attachmentFolderPath")
                    .into_iter()
                    .next()
            });
        Some(Resolver {
            vault,
            note_dir,
            attachments,
        })
    }

    /// Checks the places in order and gives the first existing file.
    pub fn find(&self, name: &str) -> Option<PathBuf> {
        self.candidates(name)
            .into_iter()
            .find(|candidate| candidate.is_file())
    }

    /// The exact paths that are checked for a link name (all inside the vault).
    fn candidates(&self, name: &str) -> Vec<PathBuf> {
        let file = wanted_file(name);
        // A drive letter or an alternate data stream must never be checked.
        if file.contains(':') {
            return Vec::new();
        }
        let relative = file.starts_with("./") || file.starts_with("../");
        let file = file.trim_start_matches('/');
        let mut bases = Vec::new();
        if relative {
            bases.push(self.note_dir.clone());
        } else {
            bases.push(self.note_dir.clone());
            bases.push(self.vault.clone());
            if let Some(folder) = self.attachment_dir() {
                bases.push(folder);
            }
        }
        bases
            .iter()
            .filter_map(|base| inside(&self.vault, base, file))
            .collect()
    }

    /// The attachment folder: `/` is the vault root, `./` and `./sub` are below the note.
    fn attachment_dir(&self) -> Option<PathBuf> {
        let setting = self.attachments.as_deref()?.replace('\\', "/");
        let folder = match setting.strip_prefix("./") {
            Some(below_note) => inside(&self.vault, &self.note_dir, below_note),
            None if setting == "." => Some(self.note_dir.clone()),
            None => inside(&self.vault, &self.vault, setting.trim_start_matches('/')),
        };
        folder.filter(|folder| folder != &self.vault && folder != &self.note_dir)
    }
}

/// `base` joined with the relative `/`-path `relative`, if the result stays inside
/// `vault`. Handles `.` and `..` by text, without the disk.
fn inside(vault: &Path, base: &Path, relative: &str) -> Option<PathBuf> {
    let mut path = base.to_path_buf();
    for part in Path::new(relative).components() {
        match part {
            Component::Normal(name) => path.push(name),
            Component::CurDir => {}
            Component::ParentDir => {
                path.pop();
            }
            Component::Prefix(_) | Component::RootDir => return None,
        }
    }
    path.starts_with(vault).then_some(path)
}

/// The files below a vault (or folder), as relative paths with `/`. Only for the
/// click search.
#[derive(Debug)]
pub struct VaultIndex {
    /// The folder that was searched.
    root: PathBuf,
    /// The files below `root`, relative, with `/`, sorted.
    files: Vec<String>,
}

impl VaultIndex {
    /// Lists the files below `root`, at most `limit` of them. Hidden folders (`.obsidian`,
    /// `.trash`, `.git`), `node_modules`, and links and junctions are skipped; skipping
    /// links also protects against folder loops.
    pub fn build(root: &Path, limit: usize) -> VaultIndex {
        let mut files = Vec::new();
        let mut folders = vec![PathBuf::new()];
        'walk: while let Some(relative) = folders.pop() {
            let Ok(entries) = fs::read_dir(root.join(&relative)) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let name = entry.file_name();
                let Some(name) = name.to_str() else {
                    continue;
                };
                if kind.is_symlink() || name.starts_with('.') {
                    continue;
                }
                let path = relative.join(name);
                if kind.is_dir() {
                    if name != "node_modules" {
                        folders.push(path);
                    }
                } else {
                    if files.len() == limit {
                        log::warn!(
                            "wiki link search stopped after {limit} files in {}",
                            root.display()
                        );
                        break 'walk;
                    }
                    files.push(slash_path(&path));
                }
            }
        }
        files.sort();
        VaultIndex {
            root: root.to_path_buf(),
            files,
        }
    }

    /// The number of files in the list.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Gives `true` if the list has no files.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Finds the file for a wiki link name. `from` is the folder of the current note,
    /// relative to the vault, with `/`.
    ///
    /// Order (as in Obsidian): a file in the same folder, then the shortest path, then
    /// alphabetical order. Letter case is ignored.
    pub fn find(&self, name: &str, from: Option<&str>) -> Option<PathBuf> {
        let wanted = wanted_file(name);
        let wanted = wanted
            .trim_start_matches("./")
            .trim_start_matches('/')
            .to_lowercase();
        let suffix = format!("/{wanted}");
        let from = from.map(str::to_lowercase);
        let candidates: Vec<&String> = self
            .files
            .iter()
            .filter(|file| {
                let file = file.to_lowercase();
                file == wanted || file.ends_with(&suffix)
            })
            .collect();
        let in_same_folder = candidates.iter().find(|file| {
            let folder = file.rsplit_once('/').map_or("", |(folder, _)| folder);
            Some(folder.to_lowercase()) == from
        });
        let best = in_same_folder.or_else(|| {
            candidates
                .iter()
                .min_by_key(|file| file.matches('/').count())
        })?;
        // One part at a time, so that the path has only Windows separators.
        Some(
            best.split('/')
                .fold(self.root.clone(), |path, part| path.join(part)),
        )
    }
}

/// The file name for a link name, with `/`: `note` → `note.md`, `image.png` stays.
fn wanted_file(name: &str) -> String {
    let name = name.trim().replace('\\', "/");
    let extension = Path::new(&name)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    let has_file_type = match extension.as_deref() {
        Some("md" | "pdf" | "canvas") => true,
        Some(_) => media_type(Path::new(&name)).is_some(),
        None => false,
    };
    if has_file_type {
        name
    } else {
        // "v1.2 notes" is a note, not a file of type "2 notes".
        format!("{name}.md")
    }
}

/// The folder of `document` relative to `vault`, with `/` (empty for the vault root),
/// for [`VaultIndex::find`]. `None` if the document is not below the vault.
pub(crate) fn folder_in_vault(vault: &Path, document: &Path) -> Option<String> {
    document
        .parent()
        .and_then(|dir| dir.strip_prefix(vault).ok())
        .map(slash_path)
}

/// A relative path as text with `/` between the parts, as wiki links write paths.
fn slash_path(path: &Path) -> String {
    path.components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feature::{Feature, RawHtml, WikiLinks};
    use crate::render::render_in;
    use crate::site::Site;
    use crate::test_util::TempDir;

    fn write(root: &Path, files: &[&str]) {
        for file in files {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "x").unwrap();
        }
    }

    /// A vault with `files`, an optional `app.json`, and the note `document`.
    fn vault(
        name: &str,
        files: &[&str],
        app_json: Option<&str>,
        document: &str,
    ) -> (TempDir, PathBuf, PathBuf) {
        let dir = TempDir::new(name);
        let vault = dir.path().join("Vault");
        write(&vault, files);
        write(&vault, &[document]);
        if let Some(json) = app_json {
            fs::create_dir_all(vault.join(".obsidian")).unwrap();
            fs::write(vault.join(".obsidian/app.json"), json).unwrap();
        }
        let document = vault.join(document);
        (dir, vault, document)
    }

    fn render_note(vault: &Path, document: &Path, markdown: &str) -> String {
        let site = Site::for_document(vault, document);
        let env = RenderEnv {
            document: Some(document),
            vault: Some(vault),
            site: Some(&site),
            // Note embeds stay links here; `embed_tests` below tests them.
            ..RenderEnv::default()
        };
        let features: [&dyn Feature; 2] = [&RawHtml, &WikiLinks];
        render_in(markdown, &features, &env)
    }

    #[test]
    fn target_parts() {
        assert_eq!(
            Target::parse("Note"),
            Target {
                name: "Note",
                heading: None
            }
        );
        assert_eq!(
            Target::parse("Note#My Heading"),
            Target {
                name: "Note",
                heading: Some("My Heading")
            }
        );
        assert_eq!(Target::parse("Note#H1#H2").heading, Some("H2"));
        assert_eq!(Target::parse("Note#^block-id").heading, None);
        assert_eq!(Target::parse("#Local").name, "");
        assert_eq!(Target::parse(" Note # ").heading, None);
    }

    #[test]
    fn wanted_file_adds_md_only_for_notes() {
        assert_eq!(wanted_file("Note"), "Note.md");
        assert_eq!(wanted_file("Note.md"), "Note.md");
        assert_eq!(wanted_file("v1.2 notes"), "v1.2 notes.md");
        assert_eq!(wanted_file("image.PNG"), "image.PNG");
        assert_eq!(wanted_file("doc.pdf"), "doc.pdf");
        assert_eq!(wanted_file(r"folder\Note"), "folder/Note.md");
    }

    #[test]
    fn same_folder_vault_root_and_link_path_are_checked_directly() {
        let files = ["Daily/Same.md", "Root.md", "Projects/Plan.md"];
        let (_dir, vault, document) = vault("wiki-direct", &files, None, "Daily/today.md");
        let html = render_note(
            &vault,
            &document,
            "[[Same]] [[root|alias]] [[Projects/Plan#Next Step]]\n",
        );
        assert!(
            html.contains(r#"<a href="/Daily/Same.md">Same</a>"#),
            "{html}"
        );
        assert!(html.contains(r#"<a href="/Root.md">alias</a>"#), "{html}");
        assert!(
            html.contains(r#"href="/Projects/Plan.md#next-step""#),
            "{html}"
        );
        assert!(!html.contains("data-wikilink"), "{html}");
    }

    #[test]
    fn a_bare_name_in_another_folder_is_not_searched_on_open() {
        // Obsidian's "shortest path" links: only the click search finds these.
        let (_dir, vault, document) = vault(
            "wiki-no-listing",
            &["Projects/Plan.md"],
            None,
            "Daily/today.md",
        );
        let html = render_note(&vault, &document, "[[Plan]]\n");
        assert!(html.contains("data-wikilink"), "{html}");
    }

    #[test]
    fn relative_links_start_in_the_note_folder() {
        let files = ["Daily/sub/Near.md", "Sibling.md"];
        let (_dir, vault, document) = vault("wiki-relative", &files, None, "Daily/today.md");
        let html = render_note(&vault, &document, "[[./sub/Near]] [[../Sibling]]\n");
        assert!(html.contains(r#"href="/Daily/sub/Near.md""#), "{html}");
        assert!(html.contains(r#"href="/Sibling.md""#), "{html}");
    }

    #[test]
    fn image_embeds_use_the_attachment_folder_setting() {
        let files = ["Attachments/My image.png", "Other.md"];
        let json = r#"{"attachmentFolderPath":"Attachments"}"#;
        let (_dir, vault, document) =
            vault("wiki-attachments", &files, Some(json), "notes/today.md");
        let html = render_note(&vault, &document, "![[My image.png]] ![[Other]]\n");
        assert!(
            html.contains(r#"<img src="/Attachments/My%20image.png" alt="My image.png" />"#),
            "{html}"
        );
        assert!(html.contains(r#"<a href="/Other.md">Other</a>"#), "{html}");
    }

    #[test]
    fn attachment_folder_below_the_note() {
        let files = ["notes/assets/pic.png"];
        let json = r#"{"attachmentFolderPath":"./assets"}"#;
        let (_dir, vault, document) = vault(
            "wiki-attachments-below",
            &files,
            Some(json),
            "notes/today.md",
        );
        let html = render_note(&vault, &document, "![[pic.png]]\n");
        assert!(
            html.contains(r#"<img src="/notes/assets/pic.png""#),
            "{html}"
        );
    }

    #[test]
    fn heading_links_in_the_same_note() {
        let (_dir, vault, document) = vault("wiki-local-heading", &[], None, "today.md");
        let html = render_note(&vault, &document, "[[#Local Part]]\n");
        assert!(
            html.contains(r##"<a href="#local-part">#Local Part</a>"##),
            "{html}"
        );
    }

    #[test]
    fn checks_never_leave_the_vault() {
        let dir = TempDir::new("wiki-escape");
        write(dir.path(), &["secret.md"]);
        let vault = dir.path().join("Vault");
        write(&vault, &["today.md"]);
        let resolver = Resolver::new(Some(&vault), &vault.join("today.md")).unwrap();
        for name in [
            "../secret",
            "./../secret",
            "C:/Windows/win",
            r"\\server\share\x",
            "a:b",
        ] {
            assert_eq!(resolver.find(name), None, "{name}");
            for candidate in resolver.candidates(name) {
                assert!(
                    candidate.starts_with(&vault),
                    "{name}: {}",
                    candidate.display()
                );
            }
        }
    }

    #[test]
    fn click_search_finds_bare_names_and_headings() {
        let files = ["Projects/Plan.md", "Archive/deep/Plan.md"];
        let (_dir, vault, document) = vault("wiki-search", &files, None, "Daily/today.md");
        assert_eq!(
            search(Some(&vault), &document, "Plan#Next Step"),
            Some(Found {
                file: vault.join("Projects/Plan.md"),
                fragment: Some("next-step".to_owned()),
            })
        );
        let found = search(Some(&vault), &document, "Plan").unwrap();
        assert!(
            !found.file.to_str().unwrap().contains('/'),
            "{}",
            found.file.display()
        );
        assert_eq!(search(Some(&vault), &document, "Missing"), None);
        assert_eq!(search(Some(&vault), &document, "#Only heading"), None);
    }

    #[test]
    fn click_search_prefers_same_folder_then_shortest_path() {
        let files = ["a.md", "Daily/a.md", "x/y/b.md", "x/b.md"];
        let (_dir, vault, document) = vault("wiki-order", &files, None, "Daily/today.md");
        let index = VaultIndex::build(&vault, 100);
        assert_eq!(
            index.find("a", Some("Daily")),
            Some(vault.join("Daily/a.md"))
        );
        assert_eq!(index.find("b", Some("Daily")), Some(vault.join("x/b.md")));
        assert_eq!(index.find("B", None), Some(vault.join("x/b.md")));
        let _ = document;
    }

    #[test]
    fn click_search_skips_hidden_folders_and_node_modules() {
        let files = [".obsidian/x.md", ".trash/y.md", "node_modules/z.md"];
        let (_dir, vault, document) = vault("wiki-hidden", &files, None, "today.md");
        for name in ["x", "y", "z"] {
            assert_eq!(search(Some(&vault), &document, name), None, "{name}");
        }
    }

    #[test]
    fn index_stops_at_the_limit() {
        let dir = TempDir::new("wiki-limit");
        write(dir.path(), &["a.md", "b.md", "c.md"]);
        assert_eq!(VaultIndex::build(dir.path(), 2).files.len(), 2);
        assert_eq!(VaultIndex::build(dir.path(), 10).files.len(), 3);
    }

    #[test]
    fn junctions_are_not_followed() {
        let dir = TempDir::new("wiki-junction");
        let vault = dir.path().join("Vault");
        write(&vault, &["a.md"]);
        // A junction from the vault to itself would make an endless loop.
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(vault.join("loop"))
            .arg(&vault)
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}");
        assert_eq!(VaultIndex::build(&vault, 1000).files, ["a.md"]);
    }

    #[test]
    fn without_a_document_links_stay_unresolved() {
        let features: [&dyn Feature; 1] = [&WikiLinks];
        let html = render_in("[[Note]]\n", &features, &RenderEnv::default());
        assert!(html.contains("data-wikilink"), "{html}");
    }
}

/// Note embeds (`![[Note]]`) from the wiki link to the finished box, in a real
/// temporary vault. The parts without the disk are tested in `embed.rs`.
#[cfg(test)]
mod embed_tests {
    use super::*;
    use crate::embed::{Embeds, Limits, MAX_NOTE_BYTES};
    use crate::feature::{Feature, Footnotes, FrontMatter, HeadingAnchors, RawHtml, WikiLinks};
    use crate::render::render_in;
    use crate::site::Site;
    use crate::test_util::TempDir;

    /// A vault with the notes `(relative path, text)`.
    fn vault_with(name: &str, notes: &[(&str, &str)]) -> (TempDir, PathBuf) {
        let dir = TempDir::new(name);
        let vault = dir.path().join("Vault");
        for (file, text) in notes {
            let path = vault.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        (dir, vault)
    }

    /// The features of the Obsidian dialect that embeds use.
    const FEATURES: [&dyn Feature; 5] = [
        &RawHtml,
        &Footnotes,
        &HeadingAnchors,
        &FrontMatter,
        &WikiLinks,
    ];

    /// Renders the note `document` of `vault` as a page does, with the embed `limits`.
    /// Gives the HTML and the number of embedded notes.
    fn page(vault: &Path, document: &str, limits: Limits) -> (String, u32) {
        let (html, shown, _) = searched_page(vault, document, limits, true);
        (html, shown)
    }

    /// Like [`page`], and also gives whether the page searched the vault. Without
    /// `real_vault`, the folder is not a vault (as for an Obsidian note in `Downloads`).
    fn searched_page(
        folder: &Path,
        document: &str,
        limits: Limits,
        real_vault: bool,
    ) -> (String, u32, bool) {
        let document = folder.join(document);
        let text = fs::read_to_string(&document).unwrap();
        let site = Site::for_document(folder, &document);
        let embeds = Embeds::new(limits, &FEATURES);
        let env = RenderEnv {
            document: Some(&document),
            vault: real_vault.then_some(folder),
            site: Some(&site),
            embeds: Some(&embeds),
            parents: &[],
        };
        let html = render_in(&text, &FEATURES, &env);
        (html, embeds.shown(), embeds.searched())
    }

    fn limits(depth: u32, count: u32) -> Limits {
        Limits {
            depth,
            count,
            search: true,
        }
    }

    /// The default limits without the vault search (`embed_search = no`).
    fn no_search() -> Limits {
        Limits {
            search: false,
            ..Limits::default()
        }
    }

    #[test]
    fn a_whole_note_shows_in_a_box_with_its_name_as_a_link() {
        let (_dir, vault) = vault_with(
            "embed-whole",
            &[
                ("today.md", "# Today\n\n![[Projects/Plan]]\n"),
                (
                    "Projects/Plan.md",
                    "---\ntags: [x]\n---\n# Plan\n\nThe **plan** text.\n",
                ),
            ],
        );
        let (html, shown) = page(&vault, "today.md", Limits::default());
        assert_eq!(shown, 1);
        assert!(
            html.contains(
                "<div class=\"mdviewer-embed-title\"><a href=\"/Projects/Plan.md\">Plan</a></div>"
            ),
            "{html}"
        );
        assert!(html.contains("The <strong>plan</strong> text."), "{html}");
        // The front matter does not show.
        assert!(!html.contains("tags"), "{html}");
        // The box replaces the paragraph: no box inside <p>.
        assert!(!html.contains("<p><div"), "{html}");
        // Only the page heading has an id; the heading in the box has none.
        assert!(html.contains("id=\"today\""), "{html}");
        assert!(html.contains("<h1>Plan</h1>"), "{html}");
    }

    #[test]
    fn a_bare_name_in_another_folder_is_found_by_the_vault_search() {
        let (_dir, vault) = vault_with(
            "embed-search",
            &[
                ("today.md", "![[Plan]]\n\n![[Other]]\n\n[[Plain]]\n"),
                ("Projects/Plan.md", "Plan text\n"),
                ("Archive/Old/Other.md", "Other text\n"),
                ("Archive/Plain.md", "x"),
            ],
        );
        let (html, shown, searched) = searched_page(&vault, "today.md", Limits::default(), true);
        assert!(searched);
        assert_eq!(shown, 2);
        assert!(
            html.contains("<a href=\"/Projects/Plan.md\">Plan</a>"),
            "{html}"
        );
        assert!(
            html.contains("Plan text") && html.contains("Other text"),
            "{html}"
        );
        // A plain wiki link stays faded until a click, also when the page searched.
        assert!(html.contains("data-wikilink"), "{html}");
        assert!(!html.contains("/Archive/Plain.md"), "{html}");
    }

    #[test]
    fn the_vault_search_takes_the_shortest_path_as_obsidian_does() {
        // A note in the folder of the embedding note is found by the exact checks, so
        // the search decides only between other folders.
        let (_dir, vault) = vault_with(
            "embed-search-order",
            &[
                ("Daily/today.md", "![[Projects/Plan]]\n"),
                ("Projects/Plan.md", "![[Shared]]\n"),
                ("Projects/Deep/Shared.md", "Deep shared\n"),
                ("Projects/Shared copy/Shared.md", "x"),
                ("Other/Shared.md", "Other shared\n"),
            ],
        );
        let (html, _) = page(&vault, "Daily/today.md", Limits::default());
        // No `Shared.md` in Projects/ itself, so the shortest path wins: Other/Shared.md.
        assert!(html.contains("Other shared"), "{html}");
    }

    #[test]
    fn without_embed_search_a_bare_name_in_another_folder_stays_a_faded_link() {
        let (_dir, vault) = vault_with(
            "embed-no-search",
            &[
                ("today.md", "![[Plan]]\n"),
                ("Projects/Plan.md", "Plan text\n"),
            ],
        );
        let (html, shown, searched) = searched_page(&vault, "today.md", no_search(), true);
        assert!(!searched);
        assert_eq!(shown, 0);
        assert!(!html.contains("Plan text"), "{html}");
        assert!(html.contains("data-wikilink"), "{html}");
    }

    #[test]
    fn outside_a_real_vault_the_folder_is_not_searched() {
        // An Obsidian note detected from its text alone, for example in Downloads.
        let (_dir, folder) = vault_with(
            "embed-no-vault",
            &[("today.md", "![[Plan]]\n"), ("sub/Plan.md", "Plan text\n")],
        );
        let (html, shown, searched) = searched_page(&folder, "today.md", Limits::default(), false);
        assert!(!searched);
        assert_eq!(shown, 0);
        assert!(html.contains("data-wikilink"), "{html}");
    }

    #[test]
    fn the_vault_is_searched_only_when_an_embed_needs_it() {
        let (_dir, vault) = vault_with(
            "embed-search-needed",
            &[
                ("today.md", "![[Here]]\n\n![[Gone]]\n"),
                ("Here.md", "Here text\n"),
                ("sub/x.md", "x"),
            ],
        );
        // Found at an exact place: no search.
        let only_here = vault.join("only.md");
        fs::write(&only_here, "![[Here]]\n").unwrap();
        let (_, shown, searched) = searched_page(&vault, "only.md", Limits::default(), true);
        assert_eq!(shown, 1);
        assert!(!searched);
        // A missing note: one search; the embed stays a faded link.
        let (html, _, searched) = searched_page(&vault, "today.md", Limits::default(), true);
        assert!(searched);
        assert!(html.contains("data-wikilink"), "{html}");
        // At the depth limit, nothing can show, so nothing is searched.
        let (_, _, searched) = searched_page(&vault, "today.md", limits(0, 100), true);
        assert!(!searched);
    }

    #[test]
    fn a_heading_shows_its_section_only() {
        let note = "# Plan\n\nIntro.\n\n## Goals\n\nGoal text.\n\n### Detail\n\nDetail text.\n\n\
                    ## Risks\n\nRisk text.\n";
        let (_dir, vault) = vault_with(
            "embed-section",
            &[("today.md", "![[Plan#Goals]]\n"), ("Plan.md", note)],
        );
        let (html, _) = page(&vault, "today.md", Limits::default());
        assert!(
            html.contains("<a href=\"/Plan.md#goals\">Plan \u{203a} Goals</a>"),
            "{html}"
        );
        for shown in [
            "<h2>Goals</h2>",
            "Goal text.",
            "<h3>Detail</h3>",
            "Detail text.",
        ] {
            assert!(html.contains(shown), "{shown}: {html}");
        }
        for hidden in ["Intro.", "Risk text.", "<h1>"] {
            assert!(!html.contains(hidden), "{hidden}: {html}");
        }
    }

    #[test]
    fn a_missing_heading_says_so_and_an_alias_is_the_title() {
        let (_dir, vault) = vault_with(
            "embed-no-heading",
            &[
                (
                    "today.md",
                    "![[Plan#Nothing|My plan]]\n\n![[Plan|Other name]]\n",
                ),
                ("Plan.md", "# Plan\n\nText.\n"),
            ],
        );
        let (html, _) = page(&vault, "today.md", Limits::default());
        assert!(html.contains(">My plan</a>"), "{html}");
        assert!(
            html.contains("Not shown: the note has no heading \u{201c}Nothing\u{201d}."),
            "{html}"
        );
        assert!(
            html.contains("<a href=\"/Plan.md\">Other name</a>"),
            "{html}"
        );
    }

    #[test]
    fn links_images_and_wiki_links_in_the_box_use_the_folder_of_the_embedded_note() {
        let (_dir, vault) = vault_with(
            "embed-folders",
            &[
                ("Daily/today.md", "![[Projects/Plan]]\n"),
                (
                    "Projects/Plan.md",
                    "![chart](img/chart.png) [next](Next.md) [[Sibling]] [[#Goals]] \
                     [web](https://example.com/a)\n",
                ),
                ("Projects/Sibling.md", "x"),
                ("Projects/Next.md", "x"),
            ],
        );
        let (html, _) = page(&vault, "Daily/today.md", Limits::default());
        for expected in [
            "src=\"/Projects/img/chart.png\"",
            "href=\"/Projects/Next.md\"",
            "href=\"/Projects/Sibling.md\"",
            "href=\"/Projects/Plan.md#goals\"",
            "href=\"https://example.com/a\"",
        ] {
            assert!(html.contains(expected), "{expected}: {html}");
        }
    }

    #[test]
    fn nested_embeds_show_inside_each_other_up_to_the_depth() {
        let (_dir, vault) = vault_with(
            "embed-depth",
            &[
                ("a.md", "![[b]]\n"),
                ("b.md", "B text\n\n![[sub/c]]\n"),
                ("sub/c.md", "C text ![x](x.png)\n\n![[d]]\n"),
                ("sub/d.md", "D text\n"),
            ],
        );
        let (html, shown) = page(&vault, "a.md", limits(2, 100));
        assert_eq!(shown, 2);
        assert!(html.contains("B text"), "{html}");
        assert!(html.contains("C text"), "{html}");
        // c.md is in sub/, so its image and its embed use sub/.
        assert!(html.contains("src=\"/sub/x.png\""), "{html}");
        assert!(!html.contains("D text"), "{html}");
        assert!(
            html.contains(
                "Not shown: more than 2 levels of embedded notes (embed_depth in settings.ini)."
            ),
            "{html}"
        );
        assert!(html.contains("<a href=\"/sub/d.md\">d</a>"), "{html}");

        let (html, shown) = page(&vault, "a.md", Limits::default());
        assert_eq!(shown, 3);
        assert!(html.contains("D text"), "{html}");
    }

    #[test]
    fn depth_0_keeps_note_embeds_as_links() {
        let (_dir, vault) = vault_with("embed-off", &[("a.md", "![[b]]\n"), ("b.md", "B text\n")]);
        let (html, shown) = page(&vault, "a.md", limits(0, 100));
        assert_eq!(shown, 0);
        assert!(!html.contains("B text"), "{html}");
        assert!(!html.contains("mdviewer-embed"), "{html}");
        assert!(html.contains("<a href=\"/b.md\">b</a>"), "{html}");
    }

    #[test]
    fn loops_stop_at_the_first_repeat() {
        let (_dir, vault) = vault_with(
            "embed-loop",
            &[
                ("self.md", "Self text\n\n![[self]]\n"),
                ("a.md", "A text\n\n![[b]]\n"),
                ("B.md", "B text\n\n![[A]]\n"),
            ],
        );
        let reason = "Not shown: this note is already shown above (it embeds itself).";
        let (html, shown) = page(&vault, "self.md", Limits::default());
        assert_eq!(shown, 0);
        assert_eq!(html.matches("Self text").count(), 1, "{html}");
        assert!(html.contains(reason), "{html}");

        // a → B → A: letter case does not count on Windows.
        let (html, shown) = page(&vault, "a.md", Limits::default());
        assert_eq!(shown, 1);
        assert_eq!(html.matches("A text").count(), 1, "{html}");
        assert_eq!(html.matches("B text").count(), 1, "{html}");
        assert!(html.contains(reason), "{html}");
    }

    #[test]
    fn the_count_limit_is_for_the_whole_page() {
        let (_dir, vault) = vault_with(
            "embed-count",
            &[
                ("a.md", "![[b]]\n\n![[c]]\n\n![[d]]\n"),
                ("b.md", "B text\n"),
                ("c.md", "C text\n"),
                ("d.md", "D text\n"),
            ],
        );
        let (html, shown) = page(&vault, "a.md", limits(5, 2));
        assert_eq!(shown, 2);
        assert!(html.contains("B text") && html.contains("C text"), "{html}");
        assert!(!html.contains("D text"), "{html}");
        assert!(
            html.contains(
                "Not shown: more than 2 embedded notes on this page (embed_limit in settings.ini)."
            ),
            "{html}"
        );
    }

    #[test]
    fn footnotes_of_a_box_have_their_own_ids_and_numbers() {
        let (_dir, vault) = vault_with(
            "embed-footnotes",
            &[
                ("a.md", "Page[^1]\n\n![[b]]\n\n[^1]: Page note.\n"),
                (
                    "b.md",
                    "Box[^1] and[^2]\n\n[^1]: Box note.\n[^2]: Second.\n",
                ),
            ],
        );
        let (html, _) = page(&vault, "a.md", Limits::default());
        assert!(html.contains("id=\"fn-1\""), "{html}");
        assert!(html.contains("id=\"fn-mdviewer-embed-1-1\""), "{html}");
        assert!(html.contains("href=\"#fn-mdviewer-embed-1-2\""), "{html}");
        assert_eq!(html.matches("id=\"fn-1\"").count(), 1, "{html}");
    }

    #[test]
    fn a_section_keeps_only_the_footnotes_that_it_uses() {
        let (_dir, vault) = vault_with(
            "embed-section-footnotes",
            &[
                ("a.md", "![[b#Two]]\n"),
                (
                    "b.md",
                    "# One\n\nOne[^x]\n\n# Two\n\nTwo[^y]\n\n[^x]: Note X.\n[^y]: Note Y.\n",
                ),
            ],
        );
        let (html, _) = page(&vault, "a.md", Limits::default());
        assert!(html.contains("Note Y."), "{html}");
        assert!(!html.contains("Note X."), "{html}");
    }

    #[test]
    fn an_embed_in_a_sentence_stays_in_its_paragraph() {
        let (_dir, vault) = vault_with(
            "embed-inline",
            &[("a.md", "See ![[b]] here.\n"), ("b.md", "B text\n")],
        );
        let (html, _) = page(&vault, "a.md", Limits::default());
        assert!(
            html.contains("<p>See <div class=\"mdviewer-embed\">"),
            "{html}"
        );
        assert!(html.contains("B text"), "{html}");
    }

    #[test]
    fn two_embeds_on_two_lines_become_one_block() {
        let (_dir, vault) = vault_with(
            "embed-two-lines",
            &[
                ("a.md", "![[b]]\n![[c]]\n"),
                ("b.md", "B text\n"),
                ("c.md", "C text\n"),
            ],
        );
        let (html, shown) = page(&vault, "a.md", Limits::default());
        assert_eq!(shown, 2);
        assert!(html.starts_with("<div class=\"mdviewer-embed\">"), "{html}");
    }

    #[test]
    fn large_missing_and_other_files_are_not_embedded() {
        let big = "x".repeat(MAX_NOTE_BYTES as usize + 1);
        let (_dir, vault) = vault_with(
            "embed-other",
            &[
                (
                    "a.md",
                    "![[big]]\n\n![[missing]]\n\n![[doc.pdf]]\n\n![[pic.png]]\n",
                ),
                ("big.md", &big),
                ("doc.pdf", "x"),
                ("pic.png", "x"),
            ],
        );
        let (html, shown) = page(&vault, "a.md", Limits::default());
        assert_eq!(shown, 0);
        assert!(
            html.contains("Not shown: the note is larger than 1 MB."),
            "{html}"
        );
        // As before: a missing note is a faded wiki link, a PDF is a link, an image an image.
        assert!(html.contains("data-wikilink"), "{html}");
        assert!(html.contains("<a href=\"/doc.pdf\">"), "{html}");
        assert!(html.contains("<img src=\"/pic.png\""), "{html}");
    }

    #[test]
    fn without_raw_html_note_embeds_stay_links() {
        let (_dir, vault) = vault_with(
            "embed-no-raw",
            &[("a.md", "![[b]]\n"), ("b.md", "B text\n")],
        );
        let document = vault.join("a.md");
        let site = Site::for_document(&vault, &document);
        let features: [&dyn Feature; 1] = [&WikiLinks];
        let embeds = Embeds::new(Limits::default(), &features);
        let env = RenderEnv {
            document: Some(&document),
            vault: Some(&vault),
            site: Some(&site),
            embeds: Some(&embeds),
            parents: &[],
        };
        let html = render_in("![[b]]\n", &features, &env);
        assert!(html.contains("<a href=\"/b.md\">"), "{html}");
        assert!(!html.contains("B text"), "{html}");
    }
}
