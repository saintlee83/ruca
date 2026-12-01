//! Orca's file icons: the Lucide glyph for a file by its name or extension, from Orca's own
//! tables (src/renderer/src/lib/file-icons).

use crate::icons::Icon;

/// Extensions of more than one part, matched before the last one.
const COMPOUND: &[&str] = &["tar.bz2", "tar.gz", "tar.xz"];

/// The icon for an exact file name, in lower case; sorted.
static BY_NAME: &[(&str, &str)] = &[
    (".babelrc", "FileSliders"),
    (".dockerignore", "FileSliders"),
    (".editorconfig", "FileSliders"),
    (".eslintrc", "FileSliders"),
    (".eslintrc.cjs", "FileSliders"),
    (".eslintrc.js", "FileSliders"),
    (".eslintrc.json", "FileJson"),
    (".eslintrc.yaml", "FileSliders"),
    (".eslintrc.yml", "FileSliders"),
    (".gitattributes", "FileSliders"),
    (".gitignore", "FileSliders"),
    (".npmrc", "FileSliders"),
    (".prettierrc", "FileSliders"),
    (".prettierrc.json", "FileJson"),
    (".prettierrc.yaml", "FileSliders"),
    (".prettierrc.yml", "FileSliders"),
    ("agents.md", "FileText"),
    ("authors", "FileText"),
    ("bun.lock", "FileBox"),
    ("bun.lockb", "FileBox"),
    ("cargo.lock", "FileBox"),
    ("cargo.toml", "FileBox"),
    ("changelog", "FileText"),
    ("changelog.md", "FileText"),
    ("cmakelists.txt", "FileCog"),
    ("codeowners", "FileKey"),
    ("components.json", "FileSliders"),
    ("composer.json", "FileBox"),
    ("composer.lock", "FileBox"),
    ("contributing", "FileText"),
    ("contributing.md", "FileText"),
    ("copying", "FileKey"),
    ("dockerfile", "FileCog"),
    ("gemfile", "FileBox"),
    ("go.mod", "FileBox"),
    ("go.sum", "FileBox"),
    ("license", "FileKey"),
    ("makefile", "FileTerminal"),
    ("meson.build", "FileCog"),
    ("notice", "FileKey"),
    ("package-lock.json", "FileBox"),
    ("package.json", "FileBox"),
    ("pipfile", "FileBox"),
    ("pnpm-lock.yaml", "FileBox"),
    ("pnpm-workspace.yaml", "FileBox"),
    ("poetry.lock", "FileBox"),
    ("pom.xml", "FileBox"),
    ("postcss.config.cjs", "FileSliders"),
    ("postcss.config.js", "FileSliders"),
    ("postcss.config.mjs", "FileSliders"),
    ("postcss.config.ts", "FileSliders"),
    ("pyproject.toml", "FileBox"),
    ("readme", "FileText"),
    ("readme.md", "FileText"),
    ("requirements-dev.txt", "FileBox"),
    ("requirements.txt", "FileBox"),
    ("security", "FileLock"),
    ("security.md", "FileLock"),
    ("settings.gradle", "FileCog"),
    ("settings.gradle.kts", "FileCog"),
    ("tailwind.config.cjs", "FileSliders"),
    ("tailwind.config.js", "FileSliders"),
    ("tailwind.config.mjs", "FileSliders"),
    ("tailwind.config.ts", "FileSliders"),
    ("todo", "FileText"),
    ("tsconfig.json", "FileSliders"),
    ("vite.config.js", "FileSliders"),
    ("vite.config.mjs", "FileSliders"),
    ("vite.config.ts", "FileSliders"),
    ("vitest.config.js", "FileSliders"),
    ("vitest.config.mjs", "FileSliders"),
    ("vitest.config.ts", "FileSliders"),
    ("yarn.lock", "FileBox"),
];

/// The icon for an extension, in lower case; sorted.
static BY_EXTENSION: &[(&str, &str)] = &[
    ("7z", "FileArchive"),
    ("aac", "FileMusic"),
    ("adoc", "FileText"),
    ("ai", "FileImage"),
    ("asc", "FileKey"),
    ("astro", "FileCode"),
    ("avi", "FileVideo"),
    ("avif", "FileImage"),
    ("bash", "FileTerminal"),
    ("bat", "FileTerminal"),
    ("blend", "FileAxis3D"),
    ("bmp", "FileImage"),
    ("br", "FileArchive"),
    ("bz2", "FileArchive"),
    ("c", "FileCode"),
    ("cc", "FileCode"),
    ("cer", "FileKey"),
    ("cfg", "FileSliders"),
    ("cjs", "FileCode"),
    ("clj", "FileCode"),
    ("cmd", "FileTerminal"),
    ("conf", "FileSliders"),
    ("cpp", "FileCode"),
    ("crt", "FileKey"),
    ("cs", "FileCode"),
    ("css", "FileType"),
    ("csv", "FileSpreadsheet"),
    ("cts", "FileCode"),
    ("cxx", "FileCode"),
    ("dart", "FileCode"),
    ("db", "Database"),
    ("diff", "FileDiff"),
    ("dmg", "FileArchive"),
    ("doc", "FileText"),
    ("docx", "FileText"),
    ("duckdb", "Database"),
    ("eot", "FileType"),
    ("eps", "FileImage"),
    ("erl", "FileCode"),
    ("ex", "FileCode"),
    ("exs", "FileCode"),
    ("fbx", "FileAxis3D"),
    ("fish", "FileTerminal"),
    ("flac", "FileMusic"),
    ("fs", "FileCode"),
    ("fsx", "FileCode"),
    ("gif", "FileImage"),
    ("glb", "FileAxis3D"),
    ("gltf", "FileAxis3D"),
    ("go", "FileCode"),
    ("gpg", "FileKey"),
    ("gql", "FileBraces"),
    ("gradle", "FileCog"),
    ("graphql", "FileBraces"),
    ("gz", "FileArchive"),
    ("h", "FileCode"),
    ("hcl", "FileSliders"),
    ("heic", "FileImage"),
    ("hpp", "FileCode"),
    ("hrl", "FileCode"),
    ("hs", "FileCode"),
    ("htm", "FileCode"),
    ("html", "FileCode"),
    ("ico", "FileImage"),
    ("ini", "FileSliders"),
    ("ipynb", "FileChartColumn"),
    ("iso", "FileArchive"),
    ("java", "FileCode"),
    ("jpeg", "FileImage"),
    ("jpg", "FileImage"),
    ("js", "FileCode"),
    ("json", "FileJson"),
    ("json5", "FileJson"),
    ("jsonc", "FileJson"),
    ("jsx", "FileCode"),
    ("key", "FileKey"),
    ("kt", "FileCode"),
    ("kts", "FileCode"),
    ("less", "FileType"),
    ("lock", "FileLock"),
    ("log", "FileText"),
    ("lua", "FileCode"),
    ("m4a", "FileMusic"),
    ("m4v", "FileVideo"),
    ("md", "FileText"),
    ("mdx", "FileText"),
    ("mjs", "FileCode"),
    ("mkv", "FileVideo"),
    ("mmd", "FileChartColumn"),
    ("mov", "FileVideo"),
    ("mp3", "FileMusic"),
    ("mp4", "FileVideo"),
    ("mpeg", "FileVideo"),
    ("mpg", "FileVideo"),
    ("mts", "FileCode"),
    ("nim", "FileCode"),
    ("nu", "FileTerminal"),
    ("obj", "FileAxis3D"),
    ("ods", "FileSpreadsheet"),
    ("ogg", "FileMusic"),
    ("opus", "FileMusic"),
    ("otf", "FileType"),
    ("p12", "FileLock"),
    ("patch", "FileDiff"),
    ("pdf", "FileText"),
    ("pem", "FileKey"),
    ("pfx", "FileLock"),
    ("php", "FileCode"),
    ("pl", "FileCode"),
    ("pm", "FileCode"),
    ("png", "FileImage"),
    ("ppt", "FileChartColumn"),
    ("pptx", "FileChartColumn"),
    ("prisma", "Database"),
    ("properties", "FileSliders"),
    ("proto", "FileBraces"),
    ("ps1", "FileTerminal"),
    ("psd", "FileImage"),
    ("pub", "FileKey"),
    ("py", "FileCode"),
    ("qmd", "FileText"),
    ("r", "FileCode"),
    ("rar", "FileArchive"),
    ("rb", "FileCode"),
    ("rmarkdown", "FileText"),
    ("rmd", "FileText"),
    ("rs", "FileCode"),
    ("rst", "FileText"),
    ("rtf", "FileText"),
    ("sass", "FileType"),
    ("scala", "FileCode"),
    ("scss", "FileType"),
    ("sh", "FileTerminal"),
    ("sol", "FileCode"),
    ("sql", "Database"),
    ("sqlite", "Database"),
    ("sqlite3", "Database"),
    ("stl", "FileAxis3D"),
    ("svelte", "FileCode"),
    ("svg", "FileImage"),
    ("swift", "FileCode"),
    ("tar", "FileArchive"),
    ("tar.bz2", "FileArchive"),
    ("tar.gz", "FileArchive"),
    ("tar.xz", "FileArchive"),
    ("tbz2", "FileArchive"),
    ("tex", "FileText"),
    ("tf", "FileSliders"),
    ("tfvars", "FileSliders"),
    ("tgz", "FileArchive"),
    ("tif", "FileImage"),
    ("tiff", "FileImage"),
    ("toml", "FileSliders"),
    ("ts", "FileCode"),
    ("tsv", "FileSpreadsheet"),
    ("tsx", "FileCode"),
    ("ttf", "FileType"),
    ("txt", "FileText"),
    ("txz", "FileArchive"),
    ("vb", "FileCode"),
    ("vue", "FileCode"),
    ("wav", "FileMusic"),
    ("webm", "FileVideo"),
    ("webp", "FileImage"),
    ("woff", "FileType"),
    ("woff2", "FileType"),
    ("xhtml", "FileCode"),
    ("xls", "FileSpreadsheet"),
    ("xlsx", "FileSpreadsheet"),
    ("xml", "FileCode"),
    ("xz", "FileArchive"),
    ("yaml", "FileSliders"),
    ("yml", "FileSliders"),
    ("zig", "FileCode"),
    ("zip", "FileArchive"),
    ("zsh", "FileTerminal"),
];

/// The icon Orca draws for a file at `path`.
pub fn for_path(path: &str) -> Icon {
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_lowercase();
    let find = |table: &[(&str, &'static str)], key: &str| {
        table
            .binary_search_by(|(k, _)| (*k).cmp(key))
            .ok()
            .map(|at| Icon::named(table[at].1))
    };
    if name.is_empty() {
        return Icon::File;
    }
    if let Some(icon) = find(BY_NAME, &name) {
        return icon;
    }
    if name == ".env" || name.starts_with(".env.") {
        return Icon::named("FileLock");
    }
    if name == "dockerfile" || name.starts_with("dockerfile.") {
        return Icon::named("FileCog");
    }
    if name == "makefile" || name.starts_with("makefile.") {
        return Icon::named("FileTerminal");
    }
    let extension = COMPOUND
        .iter()
        .find(|ext| name.ends_with(&format!(".{ext}")))
        .map(|ext| (*ext).to_owned())
        .or_else(|| match name.rfind('.') {
            Some(dot) if dot > 0 && dot + 1 < name.len() => Some(name[dot + 1..].to_owned()),
            _ => None,
        });
    extension
        .and_then(|ext| find(BY_EXTENSION, &ext))
        .unwrap_or(Icon::File)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_get_orcas_icons_by_name_then_extension() {
        assert!(BY_NAME.windows(2).all(|p| p[0].0 < p[1].0));
        assert!(BY_EXTENSION.windows(2).all(|p| p[0].0 < p[1].0));
        assert_eq!(for_path("src/main.rs"), Icon::named("FileCode"));
        assert_eq!(for_path("a/.env.local"), Icon::named("FileLock"));
        assert_eq!(for_path("Dockerfile"), Icon::named("FileCog"));
        assert_eq!(for_path("README"), Icon::named("FileText"));
        assert_eq!(for_path("notes"), Icon::File);
        assert_eq!(for_path(".gitignore"), for_path("x/.gitignore"));
        assert_eq!(for_path("pic.PNG"), Icon::named("FileImage"));
    }
}
