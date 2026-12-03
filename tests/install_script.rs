//! Verification tests for the zero-dependency POSIX installer (`scripts/install.sh`).

#[cfg(unix)]
mod common;

#[cfg(unix)]
mod unix_tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use crate::common::TestDir;

    fn script_path() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/install.sh")
    }

    fn host_target_triple() -> &'static str {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", "aarch64") => "aarch64-apple-darwin",
            ("macos", "x86_64") => "x86_64-apple-darwin",
            ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
            ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
            (os, arch) => panic!("unsupported test host for install.sh: {os}/{arch}"),
        }
    }

    fn sha256_hex(path: &Path) -> String {
        let output = if Command::new("sha256sum")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            Command::new("sha256sum")
                .arg(path)
                .output()
                .expect("run sha256sum")
        } else {
            Command::new("shasum")
                .args(["-a", "256"])
                .arg(path)
                .output()
                .expect("run shasum -a 256")
        };
        assert!(
            output.status.success(),
            "checksum tool failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).expect("utf-8 checksum output");
        let hex = stdout
            .split_whitespace()
            .next()
            .expect("checksum hex digest")
            .to_ascii_lowercase();
        assert_eq!(hex.len(), 64, "unexpected sha256 hex: {hex}");
        hex
    }

    fn prepare_release_fixture(dir: &Path, version: &str, tamper: bool) -> PathBuf {
        let target = host_target_triple();
        let archive_name = format!("rift-{version}-{target}.tar.gz");
        let stage_dir = dir.join("stage");
        let release_dir = dir.join("releases").join(version);
        fs::create_dir_all(&stage_dir).unwrap();
        fs::create_dir_all(&release_dir).unwrap();

        let mock_bin = stage_dir.join("rift");
        fs::write(
            &mock_bin,
            "#!/bin/sh\nif [ \"${1:-}\" = \"--version\" ]; then\n  printf 'rift 0.1.0\\n'\nelse\n  printf 'ok\\n'\nfi\n",
        )
        .unwrap();
        fs::set_permissions(&mock_bin, fs::Permissions::from_mode(0o755)).unwrap();

        let archive_path = release_dir.join(&archive_name);
        let tar = Command::new("tar")
            .arg("-czf")
            .arg(&archive_path)
            .arg("-C")
            .arg(&stage_dir)
            .arg("rift")
            .output()
            .expect("run tar");
        assert!(
            tar.status.success(),
            "tar failed: {}",
            String::from_utf8_lossy(&tar.stderr)
        );

        let mut digest = sha256_hex(&archive_path);
        if tamper {
            let flipped = if digest.starts_with('0') { '1' } else { '0' };
            digest.replace_range(0..1, &flipped.to_string());
        }

        let sums_path = release_dir.join("SHA256SUMS.txt");
        fs::write(&sums_path, format!("{digest}  {archive_name}\n")).unwrap();

        dir.join("releases")
    }

    #[test]
    fn install_script_has_valid_posix_syntax_and_is_executable() {
        let script = script_path();
        let mode = fs::metadata(&script).unwrap().permissions().mode();
        assert_ne!(mode & 0o111, 0, "scripts/install.sh must be executable");

        let out = Command::new("sh")
            .arg("-n")
            .arg(&script)
            .output()
            .expect("run sh -n");
        assert!(
            out.status.success(),
            "sh -n failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn install_script_verifies_checksum_and_installs_executable() {
        let tmp = TestDir::new("rift-install-ok");
        let releases = prepare_release_fixture(&tmp, "v0.1.0", false);
        let install_dir = tmp.join("bin");
        let base_url = format!("file://{}", releases.display());

        let out = Command::new("sh")
            .arg(script_path())
            .env("RIFT_BASE_URL", &base_url)
            .env("RIFT_VERSION", "v0.1.0")
            .env("RIFT_INSTALL_DIR", &install_dir)
            .output()
            .expect("run scripts/install.sh");
        assert!(
            out.status.success(),
            "install.sh failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );

        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains(&format!(
                "Installed rift v0.1.0 to {}/rift",
                install_dir.display()
            )),
            "unexpected stdout: {stdout}"
        );
        assert!(
            stdout.contains("export PATH="),
            "expected PATH hint when install dir is not in PATH: {stdout}"
        );

        let installed = install_dir.join("rift");
        assert!(installed.is_file(), "installed binary missing");

        let run = Command::new(&installed)
            .arg("--version")
            .output()
            .expect("run installed rift binary");
        assert!(run.status.success());
        assert_eq!(String::from_utf8_lossy(&run.stdout), "rift 0.1.0\n");
    }

    #[test]
    fn install_script_resolves_latest_version_from_api_when_unset() {
        let tmp = TestDir::new("rift-install-latest");
        let releases = prepare_release_fixture(&tmp, "v0.1.0", false);
        let api_json = tmp.join("latest.json");
        fs::write(&api_json, "{\"tag_name\": \"v0.1.0\", \"draft\": false}\n").unwrap();

        let install_dir = tmp.join("bin");
        let base_url = format!("file://{}", releases.display());
        let api_url = format!("file://{}", api_json.display());

        let out = Command::new("sh")
            .arg(script_path())
            .env_remove("RIFT_VERSION")
            .env("RIFT_BASE_URL", &base_url)
            .env("RIFT_API_URL", &api_url)
            .env("RIFT_INSTALL_DIR", &install_dir)
            .output()
            .expect("run scripts/install.sh");
        assert!(
            out.status.success(),
            "install.sh failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );

        let installed = install_dir.join("rift");
        let run = Command::new(&installed)
            .arg("--version")
            .output()
            .expect("run installed rift binary");
        assert!(run.status.success());
        assert_eq!(String::from_utf8_lossy(&run.stdout), "rift 0.1.0\n");
    }

    #[test]
    fn install_script_refuses_tampered_checksum_without_installing() {
        let tmp = TestDir::new("rift-install-tampered");
        let releases = prepare_release_fixture(&tmp, "v0.1.0", true);
        let install_dir = tmp.join("bin");
        let base_url = format!("file://{}", releases.display());

        let out = Command::new("sh")
            .arg(script_path())
            .env("RIFT_BASE_URL", &base_url)
            .env("RIFT_VERSION", "v0.1.0")
            .env("RIFT_INSTALL_DIR", &install_dir)
            .output()
            .expect("run scripts/install.sh");
        assert!(
            !out.status.success(),
            "tampered archive unexpectedly succeeded:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );

        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("checksum mismatch"),
            "expected checksum mismatch error, got: {stderr}"
        );
        assert!(
            !install_dir.join("rift").exists(),
            "tampered binary must not be installed"
        );
    }
}
