//! AppStream catalog loader. Provides the metadata (names, icons,
//! screenshots, categories) that turns package lists into an app store.

use crate::model::{Icon, Screenshot, Source};
use quick_xml::Reader;
use quick_xml::events::Event as X;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct Component {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub summary: String,
    pub description: String,
    pub developer: Option<String>,
    pub icon: Icon,
    pub categories: Vec<String>,
    pub keywords: Vec<String>,
    pub screenshots: Vec<Screenshot>,
    pub homepage: Option<String>,
    pub license: Option<String>,
    /// Native package name(s) providing this component.
    pub pkgnames: Vec<String>,
    /// Flatpak app id (from the bundle ref), when this is a flatpak.
    pub flatpak_id: Option<String>,
    pub source: Source,
    /// Catalog origin: flatpak remote name, or distro catalog origin.
    pub origin: String,
    pub version: Option<String>,
    pub release_date: Option<i64>,
    pub verified: bool,
}

impl Component {
    pub fn is_app(&self) -> bool {
        matches!(self.kind.as_str(), "desktop-application" | "desktop" | "web-application")
    }
}

#[derive(Default)]
pub struct Catalog {
    pub components: Vec<Component>,
    by_pkgname: HashMap<String, Vec<usize>>,
    by_flatpak: HashMap<String, usize>,
    by_id: HashMap<String, Vec<usize>>,
}

/// Where the catalogs and their icon caches live.
struct CatalogFile {
    xml: PathBuf,
    icon_root: IconRoot,
    source: Source,
    /// Fallback origin (flatpak remote name).
    origin: Option<String>,
}

enum IconRoot {
    /// Flatpak: `<dir>/icons/<size>/<file>`
    Flatpak(PathBuf),
    /// Distro: `<dir>/<origin>/<size>/<file>` (origin read from the XML).
    Distro(Vec<PathBuf>),
}

impl Catalog {
    /// Load every catalog found on the system.
    pub fn load(native: bool, flatpak: bool) -> Catalog {
        let mut cat = Catalog::default();
        for f in discover(native, flatpak) {
            if let Err(e) = cat.load_file(&f) {
                log::warn!("skipping AppStream catalog {}: {e:#}", f.xml.display());
            }
        }
        cat.reindex();
        log::info!("AppStream: {} components", cat.components.len());
        cat
    }

    fn reindex(&mut self) {
        self.by_pkgname.clear();
        self.by_flatpak.clear();
        self.by_id.clear();
        for (i, c) in self.components.iter().enumerate() {
            for p in &c.pkgnames {
                self.by_pkgname.entry(p.clone()).or_default().push(i);
            }
            if let Some(f) = &c.flatpak_id {
                self.by_flatpak.entry(f.clone()).or_insert(i);
            }
            self.by_id.entry(normalize_id(&c.id)).or_default().push(i);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.components.is_empty()
    }

    pub fn native_count(&self) -> usize {
        self.components.iter().filter(|c| c.source == Source::Native).count()
    }

    pub fn for_package(&self, pkgname: &str) -> Option<&Component> {
        // Prefer the desktop app when one package ships several components.
        let idx = self.by_pkgname.get(pkgname)?;
        idx.iter()
            .map(|&i| &self.components[i])
            .max_by_key(|c| (c.is_app(), c.screenshots.len()))
    }

    pub fn for_flatpak(&self, app_id: &str) -> Option<&Component> {
        self.by_flatpak.get(app_id).map(|&i| &self.components[i])
    }

    /// All components sharing an AppStream id (one per source).
    pub fn by_id(&self, id: &str) -> Vec<&Component> {
        self.by_id
            .get(&normalize_id(id))
            .map(|v| v.iter().map(|&i| &self.components[i]).collect())
            .unwrap_or_default()
    }

    pub fn get(&self, id: &str, source: Source) -> Option<&Component> {
        self.by_id(id).into_iter().find(|c| c.source == source)
    }

    pub fn search(&self, terms: &[String]) -> Vec<(u32, &Component)> {
        let mut out = Vec::new();
        'outer: for c in &self.components {
            let name = c.name.to_lowercase();
            let mut total = 0;
            for t in terms {
                let s = if name == *t {
                    120
                } else if name.starts_with(t.as_str()) {
                    70
                } else if name.contains(t.as_str()) {
                    45
                } else if c.keywords.iter().any(|k| k.to_lowercase() == *t) {
                    35
                } else if c.pkgnames.iter().any(|p| p.contains(t.as_str())) || c.id.to_lowercase().contains(t.as_str()) {
                    25
                } else if c.summary.to_lowercase().contains(t.as_str()) {
                    15
                } else {
                    continue 'outer;
                };
                total += s;
            }
            if c.is_app() {
                total += 20;
            }
            out.push((total, c));
        }
        out
    }

    fn load_file(&mut self, f: &CatalogFile) -> anyhow::Result<()> {
        let file = std::fs::File::open(&f.xml)?;
        let reader: Box<dyn BufRead> = if f.xml.extension().is_some_and(|e| e == "gz") {
            Box::new(BufReader::new(flate2::read::GzDecoder::new(file)))
        } else {
            Box::new(BufReader::with_capacity(256 * 1024, file))
        };
        parse(reader, f, &mut self.components)
    }
}

/// Strip a trailing ".desktop" so ids from different catalogs line up.
fn normalize_id(id: &str) -> String {
    id.strip_suffix(".desktop").unwrap_or(id).to_lowercase()
}

fn discover(native: bool, flatpak: bool) -> Vec<CatalogFile> {
    let mut out = Vec::new();
    if flatpak {
        let mut roots = vec![PathBuf::from("/var/lib/flatpak")];
        if let Some(d) = dirs::data_local_dir() {
            roots.push(d.join("flatpak"));
        }
        for root in roots {
            let Ok(remotes) = std::fs::read_dir(root.join("appstream")) else { continue };
            for remote in remotes.flatten() {
                let name = remote.file_name().to_string_lossy().into_owned();
                let arch_dir = remote.path().join(std::env::consts::ARCH);
                let active = arch_dir.join("active");
                for xml in [active.join("appstream.xml.gz"), active.join("appstream.xml")] {
                    if xml.exists() {
                        out.push(CatalogFile {
                            xml,
                            icon_root: IconRoot::Flatpak(active.join("icons")),
                            source: Source::Flatpak,
                            origin: Some(name.clone()),
                        });
                        break;
                    }
                }
            }
        }
    }
    if native {
        let dirs = [
            ("/usr/share/swcatalog/xml", "/usr/share/swcatalog/icons"),
            ("/var/cache/swcatalog/xml", "/var/cache/swcatalog/icons"),
            ("/usr/share/app-info/xmls", "/usr/share/app-info/icons"),
            ("/var/cache/app-info/xmls", "/var/cache/app-info/icons"),
        ];
        for (xml_dir, icon_dir) in dirs {
            let Ok(entries) = std::fs::read_dir(xml_dir) else { continue };
            let mut files: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    let n = p.to_string_lossy();
                    n.ends_with(".xml") || n.ends_with(".xml.gz")
                })
                .collect();
            files.sort();
            for xml in files {
                out.push(CatalogFile {
                    xml,
                    icon_root: IconRoot::Distro(vec![PathBuf::from(icon_dir)]),
                    source: Source::Native,
                    origin: None,
                });
            }
        }
    }
    out
}

#[derive(PartialEq, Clone, Copy)]
enum Field {
    None,
    Id,
    Name,
    Summary,
    DeveloperName,
    License,
    Pkgname,
    Category,
    Keyword,
    Url,
    Bundle,
    Icon,
    DescP,
    DescLi,
    ScreenshotImage,
    Caption,
}

fn parse(reader: impl BufRead, f: &CatalogFile, out: &mut Vec<Component>) -> anyhow::Result<()> {
    let mut r = Reader::from_reader(reader);
    r.config_mut().trim_text(false);
    let mut buf = Vec::new();

    let mut catalog_origin = f.origin.clone().unwrap_or_default();
    let mut cur: Option<Component> = None;
    let mut depth_in_component = 0usize;
    let mut field = Field::None;
    let mut text = String::new();
    // The current element carries xml:lang (a translation) -> ignore its text.
    let mut translated = false;
    let mut in_description = false;
    let mut in_developer = false;
    let mut in_screenshots = false;
    let mut url_type = String::new();
    let mut icon_attrs: (String, u32, String) = Default::default();
    let mut image_attrs: (String, u32) = Default::default();
    let mut shot: Option<Screenshot> = None;
    let mut shot_best_width = 0u32;
    let mut desc = String::new();
    let mut best_icon: (u32, Icon) = (0, Icon::None);
    let mut in_releases = false;
    let mut flatpak_verified_key = false;

    loop {
        buf.clear();
        let ev = r.read_event_into(&mut buf)?;
        match ev {
            X::Eof => break,
            X::Start(ref e) | X::Empty(ref e) => {
                let is_empty = matches!(ev, X::Empty(_));
                let tag = e.local_name();
                let tag = tag.as_ref().as_bytes();
                let mut attrs: HashMap<Vec<u8>, String> = HashMap::new();
                for a in e.attributes().flatten() {
                    let v = a.normalized_value(quick_xml::XmlVersion::default()).map(|v| v.into_owned()).unwrap_or_default();
                    attrs.insert(a.key.as_ref().as_bytes().to_vec(), v);
                }
                let attr = |k: &str| attrs.get(k.as_bytes()).cloned();
                if tag == b"components" {
                    if let Some(o) = attr("origin")
                        && f.origin.is_none() {
                            catalog_origin = o;
                        }
                    continue;
                }
                if tag == b"component" {
                    let mut c = Component {
                        kind: attr("type").unwrap_or_else(|| "generic".into()),
                        source: f.source,
                        origin: catalog_origin.clone(),
                        ..Default::default()
                    };
                    c.icon = Icon::None;
                    cur = Some(c);
                    depth_in_component = 0;
                    best_icon = (0, Icon::None);
                    if is_empty {
                        cur = None;
                    }
                    continue;
                }
                if in_description && matches!(tag, b"em" | b"code" | b"b" | b"i") {
                    continue; // inline markup keeps accumulating paragraph text
                }
                let Some(c) = cur.as_mut() else { continue };
                if !is_empty {
                    depth_in_component += 1;
                }
                translated = attrs.contains_key(b"xml:lang".as_slice()) || attrs.contains_key(b"lang".as_slice());
                text.clear();
                field = Field::None;
                match tag {
                    b"id" if depth_in_component == 1 => field = Field::Id,
                    b"name" if depth_in_component == 1 => field = Field::Name,
                    b"name" if in_developer => field = Field::DeveloperName,
                    b"developer_name" => field = Field::DeveloperName,
                    b"developer" => in_developer = true,
                    b"summary" if depth_in_component == 1 => field = Field::Summary,
                    b"project_license" => field = Field::License,
                    b"pkgname" => field = Field::Pkgname,
                    b"category" => field = Field::Category,
                    b"keyword" => field = Field::Keyword,
                    b"url" => {
                        url_type = attr("type").unwrap_or_default();
                        field = Field::Url;
                    }
                    b"bundle" if attr("type").as_deref() == Some("flatpak") => field = Field::Bundle,
                    b"icon" => {
                        icon_attrs = (
                            attr("type").unwrap_or_default(),
                            attr("width").and_then(|w| w.parse().ok()).unwrap_or(64),
                            attr("scale").unwrap_or_else(|| "1".into()),
                        );
                        field = Field::Icon;
                    }
                    b"description" if depth_in_component == 1 && !translated => {
                        in_description = true;
                        desc.clear();
                    }
                    b"p" if in_description => field = Field::DescP,
                    b"li" if in_description => field = Field::DescLi,
                    b"screenshots" => in_screenshots = true,
                    b"screenshot" if in_screenshots => {
                        shot = Some(Screenshot::default());
                        shot_best_width = 0;
                    }
                    b"image" if shot.is_some() => {
                        image_attrs = (
                            attr("type").unwrap_or_default(),
                            attr("width").and_then(|w| w.parse().ok()).unwrap_or(0),
                        );
                        field = Field::ScreenshotImage;
                    }
                    b"caption" if shot.is_some() => field = Field::Caption,
                    b"releases" => in_releases = true,
                    b"release" if in_releases && c.version.is_none() => {
                        c.version = attr("version");
                        c.release_date = attr("timestamp").and_then(|t| t.parse().ok());
                    }
                    b"value" => {
                        flatpak_verified_key = attr("key").as_deref() == Some("flathub::verification::verified");
                    }
                    _ => {}
                }
                if is_empty {
                    field = Field::None;
                }
            }
            X::Text(ref t) => {
                if field != Field::None || flatpak_verified_key {
                    text.push_str(&t.xml10_content());
                }
            }
            X::CData(ref t) => {
                if field != Field::None {
                    text.push_str(&t.xml10_content());
                }
            }
            X::GeneralRef(ref g) => {
                if field != Field::None {
                    if let Ok(Some(ch)) = g.resolve_char_ref() {
                        text.push(ch);
                    } else {
                        text.push_str(match &**g {
                            "amp" => "&",
                            "lt" => "<",
                            "gt" => ">",
                            "quot" => "\"",
                            "apos" => "'",
                            _ => "",
                        });
                    }
                }
            }
            X::End(ref e) => {
                let tag = e.local_name();
                let tag = tag.as_ref().as_bytes();
                if in_description && matches!(tag, b"em" | b"code" | b"b" | b"i") {
                    continue;
                }
                if tag == b"component" {
                    if let Some(mut c) = cur.take() {
                        c.icon = std::mem::take(&mut best_icon.1);
                        keep_component(c, out);
                    }
                    continue;
                }
                let Some(c) = cur.as_mut() else { continue };
                depth_in_component = depth_in_component.saturating_sub(1);
                let val = collapse_ws(&text);
                if !translated {
                    match field {
                        Field::Id => c.id = val.clone(),
                        Field::Name => c.name = val.clone(),
                        Field::Summary => c.summary = val.clone(),
                        Field::DeveloperName => c.developer = Some(val.clone()),
                        Field::License => c.license = Some(val.clone()),
                        Field::Pkgname => c.pkgnames.push(val.clone()),
                        Field::Category => c.categories.push(val.clone()),
                        Field::Keyword => c.keywords.push(val.clone()),
                        Field::Url if url_type == "homepage" => c.homepage = Some(val.clone()),
                        Field::Bundle => {
                            // app/<id>/<arch>/<branch>
                            c.flatpak_id = val.split('/').nth(1).map(str::to_string);
                        }
                        Field::Icon => {
                            let (kind, width, _scale) = &icon_attrs;
                            if let Some((score, icon)) = resolve_icon(kind, *width, &val, f, &catalog_origin)
                                && score > best_icon.0 {
                                    best_icon = (score, icon);
                                }
                        }
                        Field::DescP if in_description => {
                            if !desc.is_empty() {
                                desc.push_str("\n\n");
                            }
                            desc.push_str(&val);
                        }
                        Field::DescLi if in_description => {
                            if !desc.is_empty() {
                                desc.push('\n');
                            }
                            desc.push_str("• ");
                            desc.push_str(&val);
                        }
                        Field::ScreenshotImage => {
                            if let Some(s) = shot.as_mut() {
                                let (kind, width) = &image_attrs;
                                if kind == "source" {
                                    s.full = Some(val.clone());
                                    if s.url.is_empty() {
                                        s.url = val.clone();
                                    }
                                } else {
                                    // Prefer a thumbnail close to 752px wide.
                                    let good = *width >= 600 && *width <= 1300;
                                    if s.url.is_empty() || (good && (shot_best_width == 0 || *width < shot_best_width)) {
                                        s.url = val.clone();
                                        if good {
                                            shot_best_width = *width;
                                        }
                                    }
                                }
                            }
                        }
                        Field::Caption => {
                            if let Some(s) = shot.as_mut() {
                                s.caption = Some(val.clone());
                            }
                        }
                        _ => {}
                    }
                }
                if flatpak_verified_key && tag == b"value" {
                    c.verified = val == "true";
                    flatpak_verified_key = false;
                }
                match tag {
                    b"description" if in_description => {
                        in_description = false;
                        c.description = std::mem::take(&mut desc);
                    }
                    b"developer" => in_developer = false,
                    b"screenshots" => in_screenshots = false,
                    b"screenshot" => {
                        if let Some(s) = shot.take()
                            && !s.url.is_empty() {
                                c.screenshots.push(s);
                            }
                    }
                    b"releases" => in_releases = false,
                    _ => {}
                }
                field = Field::None;
                translated = false;
                text.clear();
            }
            _ => {}
        }
    }
    Ok(())
}

fn keep_component(c: Component, out: &mut Vec<Component>) {
    if c.id.is_empty() || c.name.is_empty() {
        return;
    }
    let wanted = matches!(
        c.kind.as_str(),
        "desktop-application" | "desktop" | "console-application" | "web-application"
    );
    if !wanted {
        return;
    }
    if c.source == Source::Native && c.pkgnames.is_empty() {
        return;
    }
    out.push(c);
}

fn resolve_icon(kind: &str, width: u32, value: &str, f: &CatalogFile, origin: &str) -> Option<(u32, Icon)> {
    match kind {
        "stock" => Some((10, Icon::Themed(value.to_string()))),
        "cached" => {
            let candidates: Vec<PathBuf> = match &f.icon_root {
                IconRoot::Flatpak(root) => {
                    vec![root.join(format!("{width}x{width}")).join(value)]
                }
                IconRoot::Distro(roots) => roots
                    .iter()
                    .map(|r| r.join(origin).join(format!("{width}x{width}")).join(value))
                    .collect(),
            };
            let path = candidates.into_iter().find(|p| p.exists())?;
            // Prefer 128px, then 64px.
            let score = if width >= 128 { 40 } else { 30 + width / 8 };
            Some((score, Icon::File(path.to_string_lossy().into_owned())))
        }
        "local" => Path::new(value).exists().then(|| (35, Icon::File(value.to_string()))),
        "remote" => Some((5, Icon::Remote(value.to_string()))),
        _ => None,
    }
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Parse a catalog from any reader (for tests).
pub fn parse_str(xml: &str, source: Source, origin: &str) -> Vec<Component> {
    let f = CatalogFile {
        xml: PathBuf::new(),
        icon_root: IconRoot::Flatpak(PathBuf::from("/nonexistent")),
        source,
        origin: Some(origin.into()),
    };
    let mut out = Vec::new();
    let _ = parse(BufReader::new(xml.as_bytes()), &f, &mut out);
    out
}

#[allow(dead_code)]
fn _assert_read<R: Read>() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_component() {
        let xml = r#"<?xml version="1.0"?>
<components origin="flatpak">
  <component type="desktop-application">
    <id>org.example.App</id>
    <name>Example &amp; Co</name>
    <name xml:lang="de">Beispiel</name>
    <summary>Does things</summary>
    <description><p>First para.</p><ul><li>One</li><li>Two</li></ul></description>
    <description xml:lang="de"><p>Erste.</p></description>
    <developer><name>ACME</name></developer>
    <categories><category>Graphics</category></categories>
    <url type="homepage">https://example.org</url>
    <bundle type="flatpak">app/org.example.App/x86_64/stable</bundle>
    <screenshots><screenshot type="default">
      <image type="source">https://e/full.png</image>
      <image type="thumbnail" width="624">https://e/624.png</image>
      <image type="thumbnail" width="112">https://e/112.png</image>
    </screenshot></screenshots>
    <releases><release version="2.0" timestamp="100"/><release version="1.0"/></releases>
  </component>
  <component type="runtime"><id>org.Runtime</id><name>R</name></component>
</components>"#;
        let comps = parse_str(xml, Source::Flatpak, "flathub");
        assert_eq!(comps.len(), 1);
        let c = &comps[0];
        assert_eq!(c.name, "Example & Co");
        assert_eq!(c.summary, "Does things");
        assert_eq!(c.description, "First para.\n• One\n• Two");
        assert_eq!(c.developer.as_deref(), Some("ACME"));
        assert_eq!(c.flatpak_id.as_deref(), Some("org.example.App"));
        assert_eq!(c.categories, ["Graphics"]);
        assert_eq!(c.version.as_deref(), Some("2.0"));
        assert_eq!(c.screenshots.len(), 1);
        assert_eq!(c.screenshots[0].url, "https://e/624.png");
        assert_eq!(c.screenshots[0].full.as_deref(), Some("https://e/full.png"));
    }
}

/// Catalog shared between the engine and backends; swapped on reload.
pub type SharedCatalog = std::sync::Arc<std::sync::RwLock<std::sync::Arc<Catalog>>>;
