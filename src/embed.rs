//! Embedded notes: `![[Note]]` and `![[Note#Heading]]` show the content of another
//! note in a box, as in Obsidian.
//!
//! `wiki.rs` finds the note with the same exact checks as for wiki links. If the note is
//! not there, [`find_in_vault`] searches the file names of the vault, at most one time
//! for each page (only with `embed_search = yes`, and only in a real vault). Then
//! `wiki.rs` calls [`note_box`]. This module then:
//!
//! 1. stops loops (a note that embeds itself, directly or through other notes), too
//!    many levels ([`Limits::depth`]), too many embeds on one page ([`Limits::count`])
//!    and large files ([`MAX_NOTE_BYTES`]). The box then shows the reason;
//! 2. reads the note and keeps only the section of the heading, if the link names one;
//! 3. renders it with the features of the page, but without heading ids, so that
//!    `#Heading` links always go to the headings of the page itself. Its own wiki links
//!    and embeds are resolved from the folder of the embedded note;
//! 4. changes relative links and images to paths below the site root, because the
//!    browser resolves them from the page URL, not from the embedded note;
//! 5. renames the footnotes, so that their ids are unique on the page. Each box has its
//!    own footnotes, numbered from 1, at its end.
//!
//! Block references (`![[Note#^id]]`) are not supported yet: the whole note shows.
//! Raw HTML in an embedded note (for example `<img src="a.png">`) keeps its relative
//! addresses, so they resolve from the page; only Markdown links and images change.

use std::cell::{Cell, OnceCell};
use std::collections::HashSet;
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Instant;

use comrak::nodes::{AstNode, NodeValue};
use comrak::{Arena, format_html, parse_document};
use url::{Position, Url};

use crate::feature::{Feature, HeadingAnchors};
use crate::page::escape;
use crate::render::{self, RenderEnv};
use crate::settings::{EmbedSearch, Settings};
use crate::wiki::{self, VaultIndex};
use crate::{context, platform, site};

/// The largest note that is embedded. A normal note has a few kB; with the maximum of
/// 1000 embeds, this keeps the page below about 1 GB of text in the worst case, and
/// below 100 MB with the default limit of 100.
pub const MAX_NOTE_BYTES: u64 = 1024 * 1024;

/// The CSS class of every embed box. `wiki.rs` uses it to find the boxes again.
pub const BOX_CLASS: &str = "mdviewer-embed";

/// The limits for embedded notes, from the settings (`embed_depth`, `embed_limit`,
/// `embed_search`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// How many levels of embeds show inside each other. 0: note embeds stay links.
    pub depth: u32,
    /// The maximum number of embedded notes on one page.
    pub count: u32,
    /// Whether a note that is not at the exact places is searched in the vault.
    pub search: bool,
}

impl Limits {
    /// The limits of the settings.
    pub fn of(settings: &Settings) -> Limits {
        Limits {
            depth: settings.embed_depth.get(),
            count: settings.embed_limit.get(),
            search: settings.embed_search == EmbedSearch::Yes,
        }
    }
}

impl Default for Limits {
    /// The limits of a new installation.
    fn default() -> Limits {
        Limits::of(&Settings::default())
    }
}

/// The embed state of one page: the limits, the features for embedded notes, the
/// number of embedded notes so far, and the file names of the vault after a search.
/// All levels of one page share it, and so one vault (`RenderEnv::vault`).
pub struct Embeds<'a> {
    /// The limits from the settings.
    limits: Limits,
    /// The features of the page without heading ids (see the module text).
    features: Vec<&'a dyn Feature>,
    /// Whether the features copy raw HTML. Without it, a box would show as "raw HTML
    /// omitted", so note embeds then stay links.
    raw_html: bool,
    /// The number of notes that are embedded on the page so far.
    shown: Cell<u32>,
    /// The file names of the vault, after the first search of this page.
    index: OnceCell<VaultIndex>,
}

impl<'a> Embeds<'a> {
    /// The embed state for a page that `features` render.
    pub fn new(limits: Limits, features: &[&'a dyn Feature]) -> Embeds<'a> {
        let features: Vec<&dyn Feature> = features
            .iter()
            .copied()
            .filter(|feature| feature.id() != HeadingAnchors.id())
            .collect();
        let raw_html = render::options(&features).render.r#unsafe;
        Embeds {
            limits,
            features,
            raw_html,
            shown: Cell::new(0),
            index: OnceCell::new(),
        }
    }

    /// The number of notes that are embedded on the page so far.
    pub fn shown(&self) -> u32 {
        self.shown.get()
    }

    /// Whether this page searched the file names of the vault.
    pub fn searched(&self) -> bool {
        self.index.get().is_some()
    }

    /// Gives `true` if an embed at this level can still show: embeds are on, and the
    /// depth and the count limit are not reached. (A loop is found later, in
    /// [`note_box`], because the note must be found first.)
    fn can_show(&self, env: &RenderEnv<'_>) -> bool {
        self.limits.depth > 0
            && self.raw_html
            && env.parents.len() < self.limits.depth as usize
            && self.shown.get() < self.limits.count
    }
}

impl fmt::Debug for Embeds<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Embeds")
            .field("limits", &self.limits)
            .field(
                "features",
                &self.features.iter().map(|f| f.id()).collect::<Vec<_>>(),
            )
            .field("raw_html", &self.raw_html)
            .field("shown", &self.shown.get())
            .field("searched", &self.searched())
            .finish()
    }
}

/// Searches the file names of the vault for an embedded note that is not at the exact
/// places (`name` is the link target without `#heading`). The order is Obsidian's: the
/// folder of the current note, then the shortest path (see [`VaultIndex::find`]).
///
/// Privacy: the vault is listed only if all of these are true, and then at most one
/// time for each page (all embeds of the page use the same list):
/// - `embed_search = yes`;
/// - the page is in a real vault (an `.obsidian` folder or Obsidian's vault list). The
///   Obsidian dialect can also come from the text alone; then the "vault" would be the
///   document folder, for example `Downloads`, which is not a vault;
/// - the embed can still show (embeds on, depth and count limit not reached).
pub fn find_in_vault(name: &str, env: &RenderEnv<'_>) -> Option<PathBuf> {
    let embeds = env.embeds?;
    let vault = env.vault?;
    let document = env.document?;
    if !embeds.limits.search || !embeds.can_show(env) {
        return None;
    }
    let index = embeds.index.get_or_init(|| {
        let started = Instant::now();
        let index = VaultIndex::build(vault, wiki::MAX_INDEX_FILES);
        log::info!(
            "embeds: vault searched ({} files) in {:.2?}",
            index.len(),
            started.elapsed()
        );
        index
    });
    index.find(name, wiki::folder_in_vault(vault, document).as_deref())
}

/// An embed that `wiki.rs` found: `![[name#heading|alias]]`.
#[derive(Debug, Clone, Copy)]
pub struct Embed<'a> {
    /// The note file (inside the vault).
    pub file: &'a Path,
    /// The URL path of the note below the site root, for example `/Projects/Plan.md`.
    pub url_path: &'a str,
    /// The heading of the section to show, or `None` for the whole note.
    pub heading: Option<&'a str>,
    /// The title of the box: the alias, or the name and the heading.
    pub title: &'a str,
}

/// The HTML box for an embedded note, or `None` if note embeds are off (`embed_depth =
/// 0`, or a page without embed state or raw HTML): then the embed stays a link.
pub fn note_box(embed: &Embed<'_>, env: &RenderEnv<'_>) -> Option<String> {
    let embeds = env.embeds?;
    if embeds.limits.depth == 0 || !embeds.raw_html {
        return None;
    }
    let href = match embed.heading {
        Some(heading) => format!("{}#{}", embed.url_path, wiki::slug(heading)),
        None => embed.url_path.to_owned(),
    };
    let skipped = |reason: &str| {
        log::debug!("embed of {} not shown: {reason}", embed.file.display());
        Some(skipped_html(&href, embed.title, reason))
    };

    // The notes above: the page, then each embedding note down to this level.
    let in_chain = env
        .parents
        .iter()
        .map(PathBuf::as_path)
        .chain(env.document)
        .any(|above| platform::same_name(above.as_os_str(), embed.file.as_os_str()));
    if in_chain {
        return skipped("this note is already shown above (it embeds itself)");
    }
    let depth = env.parents.len() + 1;
    if depth > embeds.limits.depth as usize {
        return skipped(&format!(
            "more than {} levels of embedded notes (embed_depth in settings.ini)",
            embeds.limits.depth
        ));
    }
    if embeds.shown.get() >= embeds.limits.count {
        return skipped(&format!(
            "more than {} embedded notes on this page (embed_limit in settings.ini)",
            embeds.limits.count
        ));
    }
    let text = match read_note(embed.file) {
        Ok(Some(text)) => text,
        Ok(None) => {
            return skipped(&format!(
                "the note is larger than {} MB",
                MAX_NOTE_BYTES / 1024 / 1024
            ));
        }
        Err(error) => {
            // The error text can contain the path, so it goes only to the log.
            log::warn!("cannot read {}: {error}", embed.file.display());
            return skipped("the note cannot be read");
        }
    };
    let number = embeds.shown.get() + 1;
    embeds.shown.set(number);

    let mut chain: Vec<PathBuf> = env.parents.to_vec();
    chain.extend(env.document.map(Path::to_path_buf));
    let inner = RenderEnv {
        document: Some(embed.file),
        parents: &chain,
        ..*env
    };
    match render_note(&text, embed, number, embeds, &inner) {
        Some(body) => Some(box_html(&href, embed.title, &body)),
        None => skipped(&format!(
            "the note has no heading \u{201c}{}\u{201d}",
            embed.heading.unwrap_or_default()
        )),
    }
}

/// Reads a note as text (as `context.rs` reads a document). `Ok(None)` if the note is
/// larger than [`MAX_NOTE_BYTES`]; then only that much is read.
fn read_note(file: &Path) -> io::Result<Option<String>> {
    let mut bytes = Vec::new();
    File::open(file)?
        .take(MAX_NOTE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_NOTE_BYTES {
        return Ok(None);
    }
    Ok(Some(context::decode(&bytes)))
}

/// Renders the text of an embedded note (steps 2 to 5 of the module text). `None` if
/// the embed names a heading that the note does not have.
fn render_note(
    text: &str,
    embed: &Embed<'_>,
    number: u32,
    embeds: &Embeds<'_>,
    env: &RenderEnv<'_>,
) -> Option<String> {
    let options = render::options(&embeds.features);
    let arena = Arena::new();
    let root = parse_document(&arena, text, &options);
    // The section first, so that embeds outside it are not read.
    if let Some(heading) = embed.heading
        && !keep_section(root, heading)
    {
        return None;
    }
    for feature in &embeds.features {
        feature.transform(root, env);
    }
    rebase_links(root, embed.url_path);
    rename_footnotes(root, &format!("{BOX_CLASS}-{number}-"));
    let mut html = String::with_capacity(text.len() * 2);
    format_html(root, &options, &mut html).expect("writing to a String does not fail");
    Some(html)
}

/// Keeps only the section of `heading`: the first heading with this text (compared as
/// heading ids, so letter case and punctuation do not count), and the blocks after it
/// up to the next heading of the same or a higher level. Footnote definitions that the
/// section uses stay. Gives `false` (and changes nothing) if no heading has this text.
fn keep_section<'a>(root: &'a AstNode<'a>, heading: &str) -> bool {
    let wanted = wiki::slug(heading);
    let blocks: Vec<_> = root.children().collect();
    let Some(start) = blocks
        .iter()
        .position(|block| level(block).is_some() && wiki::slug(&text_of(block)) == wanted)
    else {
        return false;
    };
    let start_level = level(blocks[start]).unwrap_or_default();
    let end = blocks[start + 1..]
        .iter()
        .position(|block| level(block).is_some_and(|other| other <= start_level))
        .map_or(blocks.len(), |offset| start + 1 + offset);
    for (index, block) in blocks.iter().enumerate() {
        let footnote = matches!(block.data().value, NodeValue::FootnoteDefinition(_));
        if (index < start || index >= end) && !footnote {
            block.detach();
        }
    }
    // comrak puts all footnote definitions at the end of the document.
    let used: HashSet<String> = root
        .descendants()
        .filter_map(|node| match &node.data().value {
            NodeValue::FootnoteReference(reference) => Some(reference.name.clone()),
            _ => None,
        })
        .collect();
    for block in root.children().collect::<Vec<_>>() {
        let unused = match &block.data().value {
            NodeValue::FootnoteDefinition(definition) => !used.contains(&definition.name),
            _ => false,
        };
        if unused {
            block.detach();
        }
    }
    true
}

/// The level of a heading block, or `None` for other blocks.
fn level<'a>(node: &'a AstNode<'a>) -> Option<u8> {
    match &node.data().value {
        NodeValue::Heading(heading) => Some(heading.level),
        _ => None,
    }
}

/// The plain text of a node (for example a heading): its text and code parts.
pub fn text_of<'a>(node: &'a AstNode<'a>) -> String {
    let mut text = String::new();
    for part in node.descendants() {
        match &part.data().value {
            NodeValue::Text(literal) => text.push_str(literal),
            NodeValue::Code(code) => text.push_str(&code.literal),
            _ => {}
        }
    }
    text
}

/// Changes the relative URLs of the Markdown links and images of an embedded note to
/// paths below the site root, resolved from the note's own URL path. Web addresses,
/// `mailto:` and other absolute URLs stay. `#Heading` becomes a link to the heading in
/// the embedded note.
fn rebase_links<'a>(root: &'a AstNode<'a>, note_url_path: &str) {
    let Ok(base) = Url::parse(&format!("{}{note_url_path}", site::ORIGIN)) else {
        return;
    };
    for node in root.descendants() {
        let mut data = node.data_mut();
        let (NodeValue::Link(link) | NodeValue::Image(link)) = &mut data.value else {
            continue;
        };
        if let Some(rebased) = rebased(&base, &link.url) {
            link.url = rebased;
        }
    }
}

/// `url` resolved from `base`, as a path with query and fragment, if it stays on the
/// page origin. `None` for URLs to other origins or schemes.
fn rebased(base: &Url, url: &str) -> Option<String> {
    let joined = base.join(url).ok()?;
    (joined.origin() == base.origin()).then(|| joined[Position::BeforePath..].to_owned())
}

/// Adds `prefix` to the names of all footnotes, so that the ids (`fn-…`, `fnref-…`)
/// are unique on the page.
fn rename_footnotes<'a>(root: &'a AstNode<'a>, prefix: &str) {
    for node in root.descendants() {
        match &mut node.data_mut().value {
            NodeValue::FootnoteDefinition(definition) => definition.name.insert_str(0, prefix),
            NodeValue::FootnoteReference(reference) => reference.name.insert_str(0, prefix),
            _ => {}
        }
    }
}

/// The box with the content: the title (a link that opens the note) and the body.
fn box_html(href: &str, title: &str, body: &str) -> String {
    format!(
        "<div class=\"{BOX_CLASS}\">\n\
         <div class=\"{BOX_CLASS}-title\"><a href=\"{}\">{}</a></div>\n\
         <div class=\"{BOX_CLASS}-body\">\n{body}</div>\n\
         </div>\n",
        escape(href),
        escape(title)
    )
}

/// The box for a note that is not shown: the title (a link) and the reason.
fn skipped_html(href: &str, title: &str, reason: &str) -> String {
    format!(
        "<div class=\"{BOX_CLASS} {BOX_CLASS}-skipped\">\n\
         <div class=\"{BOX_CLASS}-title\"><a href=\"{}\">{}</a></div>\n\
         <p class=\"{BOX_CLASS}-reason\">Not shown: {}.</p>\n\
         </div>\n",
        escape(href),
        escape(title),
        escape(reason)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Url {
        Url::parse(&format!("{}/Projects/Plan.md", site::ORIGIN)).unwrap()
    }

    #[test]
    fn relative_urls_resolve_from_the_embedded_note() {
        let base = base();
        let cases = [
            ("img/a.png", "/Projects/img/a.png"),
            ("../Daily/today.md", "/Daily/today.md"),
            ("./b.md#Goals", "/Projects/b.md#Goals"),
            ("#goals", "/Projects/Plan.md#goals"),
            ("/root.md", "/root.md"),
            ("a b.png", "/Projects/a%20b.png"),
            // Out of the root: stays at the root; the site still checks each request.
            ("../../../x.png", "/x.png"),
        ];
        for (url, expected) in cases {
            assert_eq!(rebased(&base, url).as_deref(), Some(expected), "{url}");
        }
    }

    #[test]
    fn absolute_urls_stay() {
        let base = base();
        for url in [
            "https://example.com/a.png",
            "mailto:a@example.com",
            "//example.com/a.png",
            "C:\\x.png",
            "file:///C:/x.png",
        ] {
            assert_eq!(rebased(&base, url), None, "{url}");
        }
    }

    #[test]
    fn the_boxes_escape_the_title_and_the_reason() {
        let html = box_html("/a.md#x", "<b>&", "<p>body</p>\n");
        assert!(
            html.contains("<a href=\"/a.md#x\">&lt;b&gt;&amp;</a>"),
            "{html}"
        );
        assert!(html.contains("<p>body</p>"), "{html}");
        let html = skipped_html("/a.md", "A", "no heading \"<x>\"");
        assert!(
            html.contains("Not shown: no heading &quot;&lt;x&gt;&quot;."),
            "{html}"
        );
        assert!(
            html.contains("mdviewer-embed mdviewer-embed-skipped"),
            "{html}"
        );
    }

    #[test]
    fn heading_ids_are_off_for_embedded_notes() {
        use crate::feature::{RawHtml, WikiLinks};
        let features: [&dyn Feature; 3] = [&RawHtml, &HeadingAnchors, &WikiLinks];
        let embeds = Embeds::new(Limits::default(), &features);
        let ids: Vec<_> = embeds.features.iter().map(|f| f.id()).collect();
        assert_eq!(ids, ["raw-html", "wiki-links"]);
        assert!(embeds.raw_html);
        assert!(!Embeds::new(Limits::default(), &[&WikiLinks]).raw_html);
    }

    #[test]
    fn limits_come_from_the_settings() {
        assert_eq!(
            Limits::default(),
            Limits {
                depth: 5,
                count: 100,
                search: true
            }
        );
        let settings = Settings {
            embed_search: EmbedSearch::No,
            ..Settings::default()
        };
        assert!(!Limits::of(&settings).search);
    }
}
