//! Config safety contract, implemented: outside its own dirs the tool only comments out
//! hardcoded color lines (tagged `# thm:` + state path) and writes the generated value
//! beneath; tagged lines update in place; a `.bak` is made before the first edit.

use std::fs;
use std::path::{Path, PathBuf};

use crate::engine::extract::Colors;
use crate::engine::state::write_atomic;

const TAG: &str = "# thm:";

/// (`key`, `value`) if the line looks like `key = value` and isn't a comment/section.
/// Hyphens allowed (polybar-style keys); alphanumerics keep prose lines out.
fn split_key(line: &str) -> Option<(&str, &str)> {
    let t = line.trim_start();
    if t.starts_with('#') || t.starts_with(';') || t.starts_with('!') || t.starts_with('[') {
        return None;
    }
    let eq = t.find('=')?;
    let key = t[..eq].trim();
    if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return None;
    }
    Some((key, t[eq + 1..].trim()))
}

fn is_hex(v: &str) -> bool {
    v.trim_matches('"').starts_with('#')
}

/// Best-effort palette role for user config color keys (polybar/catppuccin-style names).
/// Specific names first, generic substrings after; anything unknown lands on `muted`.
pub fn role_key(key: &str) -> &'static str {
    let k = key.to_ascii_lowercase();
    for (name, role) in [
        ("background-alt", "surface"), ("surface0", "surface"), ("surface1", "border"),
        ("surface2", "border"), ("primary", "accent"), ("accent", "accent"),
        ("secondary", "accent_bright"), ("alert", "red"), ("urgent", "red"), ("critical", "red"),
        ("disabled", "muted"), ("overlay", "muted"), ("subtext", "muted"), ("comment", "muted"),
        ("surface", "surface"), ("border", "border"), ("frame", "border"),
        ("fg", "fg"), ("foreground", "fg"), ("text", "fg"),
        ("bg", "bg"), ("background", "bg"),
        ("red", "red"), ("green", "green"), ("yellow", "yellow"), ("cyan", "cyan"),
        ("blue", "blue"), ("magenta", "magenta"), ("purple", "magenta"), ("pink", "magenta"),
        ("teal", "cyan"), ("sapphire", "cyan"), ("sky", "cyan"), ("lavender", "blue"),
        ("orange", "yellow"), ("peach", "yellow"),
        ("black", "surface"), ("white", "fg"),
    ] {
        if k.contains(name) {
            return role;
        }
    }
    "muted"
}

fn lookup<'a>(key: &str, colors: &'a Colors, map: Option<&[(&str, &str)]>) -> Option<&'a String> {
    match map {
        Some(m) => m.iter().find(|(k, _)| *k == key).and_then(|(_, ck)| colors.get(*ck)),
        None => colors.get(role_key(key)),
    }
}

/// Edit `path` in place: for each untagged `key = <hex>` line whose key appears in
/// `map` (config key → palette key), comment the original out with the `# thm:` tag
/// pointing at `state_ref`, and write the generated line beneath it. Tagged lines this
/// tool wrote before are refreshed in place. First-ever edit saves `<path>.bak`.
/// Missing file → Ok(false) (caller warns). Quote `"` for dunst-style, `""` for INI.
pub fn apply_colors(path: &Path, state_ref: &str, colors: &Colors, map: &[(&str, &str)], quote: &str) -> Result<bool, String> {
    apply_inner(path, state_ref, colors, quote, Some(map))
}

/// Auto mode: every untagged `key = <hex>` line is commented out and regenerated via
/// the `role_key` heuristic — for configs with arbitrary custom color names (polybar).
pub fn apply_colors_auto(path: &Path, state_ref: &str, colors: &Colors, quote: &str) -> Result<bool, String> {
    apply_inner(path, state_ref, colors, quote, None)
}

fn apply_inner(path: &Path, state_ref: &str, colors: &Colors, quote: &str, map: Option<&[(&str, &str)]>) -> Result<bool, String> {
    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(_) => return Ok(false),
    };
    let mut bak = path.as_os_str().to_owned();
    bak.push(".bak");
    let bak = PathBuf::from(bak);
    if !bak.exists() {
        fs::copy(path, &bak).map_err(|e| e.to_string())?;
    }
    // Generated lines stay bare (`key = value`) — parsers like polybar's include-file
    // reject trailing comments — with the tag on a marker comment line above.
    // Layout per handled key:
    //   # <original line> # thm: <ref>     (commented original, kept forever)
    //   # thm: <ref>                       (marker: identifies the bare line as ours)
    //   key = value
    // Nothing is ever deleted: this pass only comments originals and refreshes our
    // bare lines (the marker directly above tells us the line is ours).
    let marker = format!("{TAG} {state_ref}");
    let mut out = String::with_capacity(content.len() + 512);
    let mut last = String::new(); // last emitted line, for marker placement
    for line in content.lines() {
        let indent = &line[..line.len() - line.trim_start().len()];
        let marker_line = format!("{indent}{marker}");
        let t = line.trim_start();
        if t.starts_with('#') {
            // comments (tagged originals, markers, prepend tags, user comments): kept verbatim
            out += line;
            out.push('\n');
            last = line.to_string();
            continue;
        }
        if let Some((key, value)) = split_key(line) {
            if is_hex(value) {
                if let Some(v) = lookup(key, colors, map).cloned() {
                    let bare_line = format!("{indent}{key} = {quote}{v}{quote}");
                    if last != marker_line {
                        if !line.contains(TAG) {
                            // true original: preserve it commented, above the marker
                            out += &format!("# {line} {TAG} {state_ref}\n");
                        }
                        out += &marker_line;
                        out.push('\n');
                    }
                    // our bare line from a previous run (or old inline-tag format): refresh in place
                    out += &bare_line;
                    out.push('\n');
                    last = bare_line;
                    continue;
                }
            }
        }
        out += line;
        out.push('\n');
        last = line.to_string();
    }
    write_atomic(path, &out).map_err(|e| e.to_string())?;
    Ok(true)
}

/// Prepend a tagged line (e.g. `import = [...]`, `include-file = ...`) at the top of
/// `path`, with its tag on a comment line above (polybar's include-file rejects
/// trailing comments). Missing file → Ok(false).
pub fn prepend_line(path: &Path, line: &str, state_ref: &str) -> Result<bool, String> {
    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(_) => return Ok(false),
    };
    if content.lines().any(|l| l.trim_end() == line) {
        return Ok(true);
    }
    let mut kept = String::new();
    for l in content.lines() {
        if l.contains(TAG) && l.contains(line) {
            continue; // old inline-tagged version of this line: replaced below
        }
        kept += l;
        kept.push('\n');
    }
    write_atomic(path, &format!("{TAG} {state_ref}\n{line}\n{kept}")).map_err(|e| e.to_string())?;
    Ok(true)
}

/// Remove a line this tool previously added, identified by our marker comment
/// directly above it (never touches user content). Used to retract an approach that
/// turned out to conflict (e.g. the polybar include-file duplicating section keys).
pub fn remove_marked_line(path: &Path, line: &str, state_ref: &str) -> Result<bool, String> {
    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(_) => return Ok(false),
    };
    let marker = format!("{TAG} {state_ref}");
    let lines: Vec<&str> = content.lines().collect();
    let mut out = String::with_capacity(content.len());
    let mut i = 0;
    let mut changed = false;
    while i < lines.len() {
        if lines[i].trim_end() == marker && i + 1 < lines.len() && lines[i + 1].trim_end() == line {
            changed = true;
            i += 2; // drop the marker + our line, nothing else
            continue;
        }
        out += lines[i];
        out.push('\n');
        i += 1;
    }
    if changed {
        write_atomic(path, &out).map_err(|e| e.to_string())?;
    }
    Ok(changed)
}

/// Append (once) or replace the interior of the thm marker block in a css file.
/// With `create`, an absent file is created containing only the block (gtk.css is
/// auto-loaded by GTK and creating it can't overwrite anything). Missing file without
/// `create` → Ok(false).
pub fn upsert_css_block(path: &Path, state_ref: &str, block: &str, create: bool) -> Result<bool, String> {
    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && create => String::new(),
        Err(_) => return Ok(false),
    };
    let begin = format!("/* BEGIN thm (mirror: {state_ref}) */");
    let end = "/* END thm */";
    let full = format!("{begin}\n{block}{end}\n");
    let out = if let Some(i) = content.find(&begin) {
        let j = content[i..].find(end).ok_or("unbalanced thm markers in css")? + i;
        format!("{}{}{}", &content[..i], full, &content[j + end.len()..])
    } else {
        let nl = if content.is_empty() || content.ends_with('\n') { "" } else { "\n" };
        format!("{content}{nl}{full}")
    };
    write_atomic(path, &out).map_err(|e| e.to_string())?;
    Ok(true)
}

/// Create the dmenu wrapper script unless one already exists (never overwrite).
/// Returns false when the file already exists — caller prints instructions.
pub fn ensure_dmenu_wrapper(path: &Path, real_dmenu: &str) -> Result<bool, String> {
    if path.exists() {
        return Ok(false);
    }
    let script = format!(
        "#!/bin/bash\n\
         # generated by thm — colors from ~/.local/state/thm/shell/shell.sh\n\
         [ -f \"$HOME/.local/state/thm/shell/shell.sh\" ] && . \"$HOME/.local/state/thm/shell/shell.sh\"\n\
         exec {real_dmenu} -nb \"${{THM_BG:-#101014}}\" -nf \"${{THM_FG:-#e6e6e6}}\" \
         -sb \"${{THM_ACCENT:-#5294e2}}\" -sf \"${{THM_ON_ACCENT:-#101014}}\" \"$@\"\n"
    );
    if let Some(d) = path.parent() {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    fs::write(path, script).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::state::{tmp, Colors};

    fn colors() -> Colors {
        let mut c = Colors::new();
        c.insert("fg".into(), "#e6e6e6".into());
        c.insert("bg".into(), "#101014".into());
        c.insert("border".into(), "#2a2a35".into());
        c.insert("surface".into(), "#15151b".into());
        c.insert("muted".into(), "#707072".into());
        c.insert("accent".into(), "#5294e2".into());
        c.insert("accent_bright".into(), "#7fb3f0".into());
        c.insert("red".into(), "#ff5c57".into());
        c.insert("green".into(), "#4caf50".into());
        c.insert("yellow".into(), "#f0d000".into());
        c.insert("cyan".into(), "#00e5f0".into());
        c.insert("blue".into(), "#5294e2".into());
        c.insert("magenta".into(), "#c792ea".into());
        c
    }

    const DUNST_MAP: &[(&str, &str)] = &[("foreground", "fg"), ("background", "bg")];

    fn read(p: &std::path::Path) -> String {
        std::fs::read_to_string(p).unwrap()
    }

    #[test]
    fn comments_out_originals_and_writes_generated_values() {
        let d = tmp();
        let p = d.join("dunstrc");
        std::fs::write(&p, "foreground = \"#cccccc\"\nbackground = #111111\nfont = Monospace 10\n").unwrap();
        apply_colors(&p, "/state/ref", &colors(), DUNST_MAP, "\"").unwrap();
        let out = read(&p);
        assert!(out.contains("# foreground = \"#cccccc\" # thm: /state/ref"), "original preserved commented:\n{out}");
        assert!(out.contains("# thm: /state/ref\nforeground = \"#e6e6e6\""), "marker + bare generated line:\n{out}");
        assert!(out.contains("background = \"#101014\""), "unquoted original handled:\n{out}");
        assert!(out.contains("font = Monospace 10"), "non-color line untouched");
        assert!(d.join("dunstrc.bak").exists(), ".bak made before first edit");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn second_edit_updates_values_without_duplicating() {
        let d = tmp();
        let p = d.join("dunstrc");
        std::fs::write(&p, "foreground = \"#cccccc\"\n").unwrap();
        apply_colors(&p, "/state/ref", &colors(), DUNST_MAP, "\"").unwrap();
        let first = read(&p);
        let mut c2 = colors();
        c2.insert("fg".into(), "#ffffff".into());
        apply_colors(&p, "/state/ref", &c2, DUNST_MAP, "\"").unwrap();
        let second = read(&p);
        assert_eq!(second.matches("# thm:").count(), 2, "exactly one original + one marker:\n{second}");
        assert!(second.contains("foreground = \"#ffffff\""), "value updated:\n{second}");
        // .bak holds the pristine pre-first-edit content, never overwritten
        assert_eq!(read(&d.join("dunstrc.bak")), "foreground = \"#cccccc\"\n");
        assert_ne!(first, second);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn missing_file_is_a_clean_skip() {
        let d = tmp();
        let r = apply_colors(&d.join("nope.conf"), "/state/ref", &colors(), DUNST_MAP, "\"").unwrap();
        assert!(!r);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn css_block_appends_once_then_replaces() {
        let d = tmp();
        let p = d.join("gtk.css");
        std::fs::write(&p, "/* mine */\nbutton { color: red; }\n").unwrap();
        upsert_css_block(&p, "/state/ref", "@define-color thm_bg #101014;\n", false).unwrap();
        upsert_css_block(&p, "/state/ref", "@define-color thm_bg #ffffff;\n", false).unwrap();
        let out = read(&p);
        assert!(out.starts_with("/* mine */"), "existing css kept first");
        assert_eq!(out.matches("BEGIN thm").count(), 1, "no duplicate blocks:\n{out}");
        assert!(out.contains("#ffffff"), "block interior replaced:\n{out}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn prepend_line_adds_once_at_top_with_tag_comment_above() {
        let d = tmp();
        let p = d.join("config.ini");
        std::fs::write(&p, "[colors]\nbg = #000000\n").unwrap();
        prepend_line(&p, "include-file = /state/ref/colors.ini", "/state/ref").unwrap();
        prepend_line(&p, "include-file = /state/ref/colors.ini", "/state/ref").unwrap();
        let out = read(&p);
        assert!(out.starts_with("# thm: /state/ref\ninclude-file = /state/ref/colors.ini\n"), "tag above, bare line:\n{out}");
        assert_eq!(out.matches("include-file").count(), 1);
        // migrates the old inline-tag format too
        std::fs::write(&p, "include-file = /state/ref/colors.ini  # thm: /state/ref\n[colors]\n").unwrap();
        prepend_line(&p, "include-file = /state/ref/colors.ini", "/state/ref").unwrap();
        let out = read(&p);
        assert_eq!(out.matches("include-file").count(), 1, "old inline version replaced:\n{out}");
        assert!(out.contains("# thm: /state/ref\ninclude-file"), "new format:\n{out}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn role_keys_map_by_name() {
        assert_eq!(role_key("background-alt"), "surface");
        assert_eq!(role_key("primary"), "accent");
        assert_eq!(role_key("secondary"), "accent_bright");
        assert_eq!(role_key("alert"), "red");
        assert_eq!(role_key("surface2"), "border");
        assert_eq!(role_key("subtext0"), "muted");
        assert_eq!(role_key("teal"), "cyan");
        assert_eq!(role_key("peach"), "yellow");
        assert_eq!(role_key("whatever"), "muted");
    }

    #[test]
    fn auto_mode_maps_polybar_style_keys_and_skips_include_lines() {
        let d = tmp();
        let p = d.join("config.ini");
        std::fs::write(
            &p,
            "# thm: /state/ref\ninclude-file = /state/ref/colors.ini\n[colors]\nbackground = #ff0000\nbackground-alt = ##00ff00\nmystery = \"#0000ff\"\nfont = Monospace\n",
        )
        .unwrap();
        apply_colors_auto(&p, "/state/ref", &colors(), "").unwrap();
        let out = read(&p);
        assert!(out.contains("# thm: /state/ref\ninclude-file = /state/ref/colors.ini"), "include block untouched:\n{out}");
        assert!(out.contains("# background = #ff0000 # thm: /state/ref"), "original commented:\n{out}");
        assert!(out.contains("background = #101014"), "bg generated unquoted:\n{out}");
        assert!(out.contains("background-alt = #15151b"), "alt→surface, double-hash handled:\n{out}");
        assert!(out.contains("mystery = #707072"), "unknown→muted:\n{out}");
        assert!(out.contains("font = Monospace"), "non-color line untouched");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn migrates_old_inline_tag_format_without_duplicating() {
        let d = tmp();
        let p = d.join("dunstrc");
        // what the first release wrote: inline tags on both lines
        std::fs::write(
            &p,
            "# foreground = \"#cccccc\" # thm: /state/ref\nforeground = \"#e6e6e6\" # thm: /state/ref\n",
        )
        .unwrap();
        apply_colors(&p, "/state/ref", &colors(), DUNST_MAP, "\"").unwrap();
        let out = read(&p);
        assert_eq!(out.matches("# thm:").count(), 2, "original + marker only:\n{out}");
        assert!(out.contains("# thm: /state/ref\nforeground = \"#e6e6e6\""), "rebuilt as marker + bare:\n{out}");
        // and a second run stays stable
        apply_colors(&p, "/state/ref", &colors(), DUNST_MAP, "\"").unwrap();
        assert_eq!(read(&p), out, "migration result is a fixed point");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn remove_marked_line_drops_only_our_pair() {
        let d = tmp();
        let p = d.join("config.ini");
        std::fs::write(
            &p,
            "include-file = /user/own.ini\n# thm: /state/ref\ninclude-file = /state/ref/colors.ini\n[colors]\nbg = #000000\n",
        )
        .unwrap();
        let changed = remove_marked_line(&p, "include-file = /state/ref/colors.ini", "/state/ref").unwrap();
        assert!(changed);
        let out = read(&p);
        assert_eq!(out.matches("include-file").count(), 1, "user's own unmarked include kept:\n{out}");
        assert!(out.contains("include-file = /user/own.ini"), "user line first:\n{out}");
        assert!(!out.contains("/state/ref/colors.ini"), "our pair removed:\n{out}");
        assert!(out.contains("[colors]\nbg = #000000"), "untouched content:\n{out}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn css_block_creates_missing_file_when_asked() {
        let d = tmp();
        let p = d.join("fresh/gtk.css");
        assert!(!upsert_css_block(&p, "/state/ref", "@define-color thm_bg #101014;\n", false).unwrap(), "no create → skip");
        assert!(upsert_css_block(&p, "/state/ref", "@define-color thm_bg #101014;\n", true).unwrap(), "create → written");
        let out = read(&p);
        assert!(out.contains("BEGIN thm") && out.contains("#101014"), "created with block only:\n{out}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn dmenu_wrapper_created_once_and_executable() {        let d = tmp();
        let p = d.join("bin/dmenu");
        assert!(ensure_dmenu_wrapper(&p, "/usr/bin/dmenu").unwrap());
        assert!(!ensure_dmenu_wrapper(&p, "/usr/bin/dmenu").unwrap(), "second call refuses");
        let s = read(&p);
        assert!(s.starts_with("#!/bin/bash") && s.contains("exec /usr/bin/dmenu"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(p.metadata().unwrap().permissions().mode() & 0o111, 0o111);
        }
        std::fs::remove_dir_all(&d).unwrap();
    }
}
