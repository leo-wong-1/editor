mod table;

use std::path::Path;
use std::str;

use icons::SvgIcon;
use util::paths::PathExt as _;

use crate::table::ICONS;

/// File and folder icons for panels and pickers, from the built-in tables in `table.rs`.
#[derive(Debug)]
pub struct FileIcons;

impl FileIcons {
    pub fn get_icon(path: &Path) -> SvgIcon {
        let get_icon_from_suffix = |suffix: &str| -> Option<SvgIcon> {
            let typ = ICONS.file_stems.get(suffix).or_else(|| ICONS.file_suffixes.get(suffix))?;
            Self::get_icon_for_type(typ)
        };
        // TODO: Associate a type with the languages and have the file's language
        //       override these associations

        if let Some(mut typ) = path.file_name().and_then(|typ| typ.to_str()) {
            // check if file name is in suffixes
            // e.g. catch file named `eslint.config.js` instead of `.eslint.config.js`
            if let Some(icon) = get_icon_from_suffix(typ) {
                return icon;
            }

            let mut first_prefix = None;
            while let Some((prefix, suffix)) = typ.split_once('.') {
                first_prefix.get_or_insert(prefix);
                if let Some(icon) = get_icon_from_suffix(suffix) {
                    return icon;
                }
                typ = suffix;
            }
            if let Some(prefix) = first_prefix.and_then(get_icon_from_suffix) {
                // check if stem (before first dot) is in stems
                // e.g. catch file named `Dockerfile.prod` or `Podfile.lock`
                return prefix;
            }
        }

        // handle cases where the file extension is made up of multiple important
        // parts (e.g Component.stories.tsx) that refer to an alternative icon style
        if let Some(suffix) = path.multiple_extensions()
            && let Some(icon) = get_icon_from_suffix(suffix.as_str())
        {
            return icon;
        }

        // primary case: check if the files extension or the hidden file name
        // matches some icon path
        if let Some(suffix) = path.extension_or_hidden_file_name()
            && let Some(icon) = get_icon_from_suffix(suffix)
        {
            return icon;
        }

        // this _should_ only happen when the file is hidden (has leading '.')
        // and is not a "special" file we have an icon (e.g. not `.eslint.config.js`)
        // that should be caught above. In the remaining cases, we want to check
        // for a normal supported extension e.g. `.data.json` -> `json`
        if let Some(extension) = path.extension().and_then(|ext| ext.to_str())
            && let Some(icon) = get_icon_from_suffix(extension)
        {
            return icon;
        }
        icons::file::FILE
    }

    fn get_icon_for_type(typ: &str) -> Option<SvgIcon> {
        ICONS.file_icons.get(typ).copied()
    }

    pub fn get_folder_icon(expanded: bool, path: &Path) -> SvgIcon {
        let named = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .and_then(|name| ICONS.named_directories.get(name));
        named.unwrap_or(&ICONS.directory).get(expanded)
    }

    pub fn get_chevron_icon(expanded: bool) -> SvgIcon {
        ICONS.chevron.get(expanded)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_icon_matches_names_suffixes_and_falls_back() {
        assert_eq!(FileIcons::get_icon(Path::new("src/main.rs")), icons::file::RUST);
        assert_eq!(FileIcons::get_icon(Path::new("Dockerfile.prod")), icons::file::DOCKER);
        assert_eq!(FileIcons::get_icon(Path::new(".config.yaml")), icons::file::YAML);
        assert_eq!(FileIcons::get_icon(Path::new("notes.unknown_ext")), icons::file::FILE);
    }

    #[test]
    fn folder_and_chevron_icons_follow_expansion() {
        assert_eq!(FileIcons::get_folder_icon(false, Path::new("src")), icons::file::FOLDER);
        assert_eq!(FileIcons::get_folder_icon(true, Path::new("src")), icons::file::FOLDER_OPEN);
        assert_eq!(FileIcons::get_chevron_icon(false), icons::file::CHEVRON_RIGHT);
        assert_eq!(FileIcons::get_chevron_icon(true), icons::file::CHEVRON_DOWN);
    }
}
