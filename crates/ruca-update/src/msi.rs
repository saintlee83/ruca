//! Per-user Windows Installer updates. Only a signed release for the exact
//! product registered to this user may leave the desktop for installation.
//! No temporary executable, arbitrary command, or elevated shell is used.
use crate::Version;

const UPGRADE: &str = "{A14D1FC7-B9C8-546D-8E23-65367A15DCF0}";
const DESKTOP: &str = "{DCAA2095-FB86-5964-82D0-F23F11A8E62D}";
const WAIT: &str = include_str!("msi/wait.ps1");

fn package(version: &Version, file: &str) -> bool {
    version.pre.is_empty()
        && version.build.is_empty()
        && file == format!("ruca-{version}-windows-x64.msi")
}

/// Only the products built by packaging/windows.wxs have this identity.
fn expected(property: impl Fn(&str) -> Option<String>, version: &Version) -> Option<String> {
    if !property("UpgradeCode")?.eq_ignore_ascii_case(UPGRADE)
        || property("ProductName")? != "ruca"
        || property("Manufacturer")? != "ruca contributors"
        || property("ProductVersion")? != version.to_string()
        || property("ALLUSERS").is_some_and(|s| !s.is_empty())
    {
        return None;
    }
    let code = property("ProductCode")?;
    let product = uuid::Uuid::parse_str(&code).ok()?;
    (!product.is_nil() && product.braced().to_string().eq_ignore_ascii_case(&code)).then_some(code)
}

#[cfg(windows)]
mod registration;
#[cfg(windows)]
mod trust;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{handoff, nsis_installation, supported};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_same_per_user_product_and_exact_version_can_be_installed() {
        let version = Version::new(1, 2, 3);
        let source = include_str!("../../../packaging/windows.wxs");
        assert!(source.contains(UPGRADE.trim_matches(['{', '}'])));
        assert!(source.contains(DESKTOP.trim_matches(['{', '}'])));
        assert!(source.contains("InstallScope=\"perUser\""));
        let product = uuid::Uuid::new_v4().braced().to_string();
        let fields = std::collections::BTreeMap::from([
            ("UpgradeCode", UPGRADE.to_owned()),
            ("ProductName", "ruca".to_owned()),
            ("ProductVersion", version.to_string()),
            ("ProductCode", product.clone()),
            ("Manufacturer", "ruca contributors".to_owned()),
        ]);
        assert_eq!(
            expected(|key| fields.get(key).cloned(), &version),
            Some(product)
        );
        for key in [
            "ProductName",
            "UpgradeCode",
            "ProductCode",
            "Manufacturer",
            "ProductVersion",
            "ALLUSERS",
        ] {
            let mut wrong = fields.clone();
            wrong.insert(key, "1".into());
            assert!(expected(|key| wrong.get(key).cloned(), &version).is_none());
        }
        assert!(package(&version, "ruca-1.2.3-windows-x64.msi"));
        assert!(!package(&version, "ruca-1.2.4-windows-x64.msi"));
        assert!(!package(&version, "ruca-1.2.3-windows-x64-setup.exe"));
    }

    #[test]
    fn the_fixed_waiter_checks_bytes_after_exit_before_invoking_the_system_installer() {
        let at = |word| WAIT.find(word).unwrap();
        assert!(at("FileShare]::Read") < at("WaitForExit(120000)"));
        assert!(at("WaitForExit(120000)") < at("Get-RucaMsiHash $held"));
        assert!(at("Get-RucaMsiHash $held") < at("$install.Start()"));
        assert!(at("$install.WaitForExit()") < at("$held.Dispose()"));
        assert!(WAIT.contains("MSIRESTARTMANAGERCONTROL=Disable"));
        assert!(WAIT.contains("/norestart"));
        assert!(!WAIT.to_ascii_lowercase().contains("runas"));
    }
}
