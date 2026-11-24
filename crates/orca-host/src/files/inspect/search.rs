use super::super::{MAX_BYTES, binary_extension, bounded_bytes};
use super::walk::{CAPACITY, OUTPUT_LIMIT, Walk};
use super::{Fault, INVALID, Scope, UNREADABLE, parts, single_file};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use regex_automata::{meta::Regex, util::syntax};
use serde_json::{Value, json};
use std::path::Path;

fn bool_param(params: &Value, key: &str) -> Result<bool, Fault> {
    params
        .get(key)
        .map(|v| v.as_bool().ok_or(INVALID))
        .transpose()
        .map(Option::unwrap_or_default)
}
fn bound(params: &Value, key: &str, default: u64, cap: u64) -> Result<usize, Fault> {
    params
        .get(key)
        .map(|v| v.as_u64().filter(|n| *n > 0).ok_or(INVALID))
        .transpose()
        .map(|n| n.unwrap_or(default).min(cap) as usize)
}
fn path_list(params: &Value, key: &str, root: Option<&Path>) -> Result<Option<Vec<String>>, Fault> {
    let Some(values) = params.get(key) else {
        return Ok(None);
    };
    let paths = values
        .as_array()
        .filter(|a| a.len() <= 100)
        .ok_or(INVALID)?;
    paths
        .iter()
        .map(|v| {
            let raw = v.as_str().ok_or(INVALID)?;
            let relative = if let Some(root) = root.filter(|_| Path::new(raw).is_absolute()) {
                if Path::new(raw) == root {
                    return Ok(String::new());
                }
                // Exclusions outside this root cannot match it.
                let Ok(p) = Path::new(raw).strip_prefix(root) else {
                    return Ok(String::from("/"));
                };
                p.to_str().ok_or(INVALID)?
            } else {
                raw
            };
            Ok(parts(relative.trim_end_matches(['/', '\\']))?.join("/"))
        })
        .collect::<Result<_, _>>()
        .map(Some)
}

fn globs(params: &Value, key: &str) -> Result<Option<GlobSet>, Fault> {
    let Some(raw) = params.get(key) else {
        return Ok(None);
    };
    let raw = raw.as_str().filter(|s| s.len() <= 1024).ok_or(INVALID)?;
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let mut builder = GlobSetBuilder::new();
    let mut start = 0;
    let mut braces = 0;
    let mut class = false;
    let mut escaped = false;
    for (pos, chr) in raw.char_indices().chain(std::iter::once((raw.len(), ','))) {
        if escaped {
            escaped = false;
            continue;
        }
        match chr {
            '\\' if !class => escaped = true,
            '[' => class = true,
            ']' => class = false,
            '{' if !class => {
                braces += 1;
                if braces > 3 {
                    return Err(INVALID);
                }
            }
            '}' if !class => braces = (braces - 1).max(0),
            ',' if !class && braces == 0 => {
                let mut pat = raw[start..pos].trim().to_owned();
                start = pos + 1;
                if pat.is_empty() {
                    continue;
                }
                if !pat.contains('/') {
                    pat = format!("**/{pat}");
                }
                builder.add(
                    GlobBuilder::new(pat.trim_start_matches('/'))
                        .literal_separator(true)
                        .build()
                        .map_err(|_| INVALID)?,
                );
            }
            _ => (),
        }
    }
    if escaped || class || braces != 0 || start <= raw.len() {
        return Err(INVALID);
    }
    Ok(Some(builder.build().map_err(|_| INVALID)?))
}

fn score(path: &str, terms: &[String]) -> Option<i64> {
    let path = path.to_lowercase();
    let name = path.rsplit('/').next()?;
    let mut score = 0;
    for term in terms {
        let mut end = 0;
        for ch in term.chars() {
            let gap = path[end..].find(ch)?;
            let at = end + gap;
            if end != 0 {
                score += gap as i64;
            }
            if path[..at].ends_with(['/', '.', '-']) {
                score -= 5;
            }
            end = at + ch.len_utf8();
        }
        if name.contains(term) {
            score -= 100;
        }
    }
    Some(score)
}

fn context(line: &str, start: usize, end: usize, column: usize, line_number: usize) -> Value {
    let width = line[start..end].encode_utf16().count();
    if line.len() <= 500 || line.chars().take(501).map(char::len_utf16).sum::<usize>() <= 500 {
        return json!({"line":line_number,"column":column,"matchLength":width,"lineContent":line});
    }
    let mut left = start;
    let mut left_width = 0;
    let left_limit = (500 - width.min(500)) / 2;
    for c in line[..start].chars().rev() {
        if left_width + c.len_utf16() > left_limit {
            break;
        }
        left -= c.len_utf8();
        left_width += c.len_utf16();
    }
    let mut right = start;
    let mut units = left_width;
    for c in line[start..].chars() {
        if units + c.len_utf16() > 500 {
            break;
        }
        right += c.len_utf8();
        units += c.len_utf16();
    }
    let snippet = format!(
        "{}{}{}",
        if left > 0 { "…" } else { "" },
        &line[left..right],
        if right < line.len() { "…" } else { "" }
    );
    json!({"line":line_number, "column":column, "matchLength":width, "lineContent":snippet,"displayColumn":1+usize::from(left>0)+left_width,"displayMatchLength":width.min(units-left_width)})
}

fn content(scope: &Scope<'_>, params: &Value) -> Result<Value, Fault> {
    let query = params["query"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 2048 && !s.contains('\n'))
        .ok_or(INVALID)?;
    let mut pattern = if bool_param(params, "useRegex")? {
        query.to_owned()
    } else {
        regex_syntax::escape(query)
    };
    if bool_param(params, "wholeWord")? {
        pattern = format!(r"\b{{start-half}}(?:{pattern})\b{{end-half}}");
    }
    let expression = Regex::builder()
        .syntax(syntax::Config::new().case_insensitive(!bool_param(params, "caseSensitive")?))
        .configure(
            Regex::config()
                .nfa_size_limit(Some(1024 * 1024))
                .hybrid_cache_capacity(1024 * 1024)
                .dfa_size_limit(Some(1024 * 1024)),
        )
        .build(&pattern)
        .map_err(|_| INVALID)?;
    let includes = globs(params, "includePattern")?;
    let excludes = globs(params, "excludePattern")?;
    let limit = bound(params, "maxResults", 2000, 2000)?;
    let mut files = Vec::new();
    let mut matches = 0;
    let mut retained = 0;
    let mut read = 0;
    let mut walk = Walk::new();
    let mut visit = |dir: &super::Dir, name: &str, path: &str, walk: &mut Walk| {
        if binary_extension(name)
            || includes.as_ref().is_some_and(|g| !g.is_match(path))
            || excludes.as_ref().is_some_and(|g| g.is_match(path))
        {
            return Ok(());
        }
        let Ok(file) = single_file(dir, name) else {
            return Ok(());
        };
        if file.metadata().map_err(|_| UNREADABLE)?.len() > MAX_BYTES as u64 {
            walk.partial = true;
            return Ok(());
        }
        let bytes = bounded_bytes(file, MAX_BYTES)?;
        read += bytes.len();
        if read > 8 * 1024 * 1024 {
            walk.exhaust();
            return Ok(());
        }
        if bytes.len() > MAX_BYTES {
            walk.partial = true;
            return Ok(());
        }
        if bytes.contains(&0) {
            return Ok(());
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return Ok(());
        };
        let mut found = Vec::new();
        for (line_index, line) in text.split_terminator('\n').enumerate() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let (mut last, mut column) = (0, 1);
            for m in expression.find_iter(line) {
                column += line[last..m.start()].encode_utf16().count();
                last = m.start();
                let value = context(line, m.start(), m.end(), column, line_index + 1);
                let mut size = value.to_string().len() + 1;
                if found.is_empty() {
                    size += 12 * path.len() + 6 * scope.share.path.as_os_str().len() + 100;
                }
                if retained + size > OUTPUT_LIMIT {
                    walk.exhaust();
                    break;
                }
                retained += size;
                found.push(value);
                matches += 1;
                if matches >= limit {
                    walk.exhaust();
                    break;
                }
            }
            if walk.stop || walk.expired() {
                break;
            }
        }
        if !found.is_empty() {
            files.push(
                json!({"filePath":scope.share.path.join(path),"relativePath":path,
                "matches":found,"matchCount":found.len()}),
            );
        }
        Ok(())
    };
    walk.run(scope, false, &[], false, &mut visit)?;
    Ok(json!({"files":files,"totalMatches":matches,"truncated":walk.partial}))
}

pub(super) fn search(scope: &Scope<'_>, method: &str, params: &Value) -> Result<Value, Fault> {
    if method == "files.search" {
        return content(scope, params);
    }
    let paths = method == "files.searchPaths";
    let mobile_list = method == "files.list";
    let markdown = method == "files.listMarkdownDocuments";
    let quick = paths && params.get("mode").is_some();
    if quick && params["mode"] != "quick-open" {
        return Err(INVALID);
    }
    let query = params
        .get("query")
        .map(|v| {
            v.as_str()
                .filter(|s| s.encode_utf16().count() <= 256)
                .ok_or(INVALID)
        })
        .transpose()?
        .unwrap_or("");
    let terms: Vec<_> = query
        .split_whitespace()
        .map(|t| t.replace('\\', "/").to_lowercase())
        .collect();
    if paths
        && params
            .get("limit")
            .is_some_and(|v| v.as_u64().is_none_or(|n| !(1..=32).contains(&n)))
    {
        return Err(INVALID);
    }
    let limit = if paths {
        bound(params, "limit", 16, 32)?
    } else {
        bound(params, "maxResults", 5000, 5000)?
    };
    let include_ignored = (!paths || quick) && bool_param(params, "includeIgnored")?;
    let excludes = if !paths || quick {
        path_list(params, "excludePaths", Some(&scope.share.path))?.unwrap_or_default()
    } else {
        Vec::new()
    };
    let candidates = path_list(params, "candidatePaths", None)?;
    let mut ranked: Vec<(i64, String, Value, usize)> = Vec::new();
    let mut walk = Walk::new();
    let mut total = 0;
    let mut retained = 0;
    if !(quick && terms.is_empty() || excludes.iter().any(String::is_empty)) {
        let visit = |_: &super::Dir, name: &str, path: &str, walk: &mut Walk| {
            if candidates
                .as_ref()
                .is_some_and(|paths| !paths.iter().any(|p| p == path))
            {
                return Ok(());
            }
            let Some(rank) = score(path, &terms) else {
                return Ok(());
            };
            let value = if markdown {
                let Some((stem, ext)) = name.rsplit_once('.') else {
                    return Ok(());
                };
                if stem.is_empty()
                    || !matches!(ext.to_ascii_lowercase().as_str(), "md" | "mdx" | "markdown")
                {
                    return Ok(());
                }
                json!({"filePath":scope.share.path.join(path),"relativePath":path,"basename":name,"name":stem})
            } else if mobile_list || paths {
                let kind = if binary_extension(name) {
                    "binary"
                } else {
                    "text"
                };
                json!({"relativePath":path,"basename":name,"kind":kind})
            } else {
                json!(path)
            };
            total += 1;
            let size = value.to_string().len() + 1;
            if ranked.len() == limit {
                if !paths {
                    walk.exhaust();
                    return Ok(());
                }
                // Consider the entire bounded inventory even when the quick-open window is full.
                let worst = ranked
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, v)| (v.0, &v.1))
                    .map(|(i, _)| i)
                    .ok_or(INVALID)?;
                if (rank, path) >= (ranked[worst].0, ranked[worst].1.as_str()) {
                    return Ok(());
                }
                retained -= ranked.swap_remove(worst).3;
            }
            if retained + size > OUTPUT_LIMIT {
                walk.exhaust();
                return Ok(());
            }
            retained += size;
            ranked.push((rank, path.to_owned(), value, size));
            Ok(())
        };
        walk.run(scope, include_ignored, &excludes, true, visit)?;
    }
    ranked.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    let files: Vec<_> = ranked.into_iter().map(|(_, _, entry, _)| entry).collect();
    if mobile_list || paths {
        let mut result = json!({"worktree":scope.share.id,"rootPath":scope.share.path,"files":files,"totalCount":total,"truncated":walk.partial || total>limit});
        if quick {
            result["quickOpenSearchVersion"] = json!(0);
        }
        Ok(result)
    } else if walk.partial
        && (markdown || params.get("maxResults").is_none() || files.len() < limit)
    {
        Err(CAPACITY)
    } else {
        Ok(json!(files))
    }
}
