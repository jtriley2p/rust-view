//! Remote project access over the system `ssh` binary.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::{env, fmt, thread};

/// A remote cargo project reached over SSH.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    /// Destination passed to `ssh`: `[user@]host`.
    pub dest: String,
    pub port: Option<u16>,
    /// Remote path as given (may be relative, `~/...`, or absolute).
    pub path: String,
}

/// One file entry returned by the remote source walk.
#[derive(Debug)]
pub enum RemoteFile {
    Ok { path: String, bytes: Vec<u8> },
    Err { path: String, message: String },
}

/// Sources requested for a single workspace package.
pub struct PackageRequest<'a> {
    pub dir: &'a str,
    pub targets: Vec<&'a str>,
}

/// Failure from parsing or talking to a remote host.
#[derive(Debug)]
pub enum SshError {
    /// SSH itself failed (spawn, connection, authentication, or framing).
    Transport { target: String, message: String },
    /// Remote `cargo metadata` failed.
    Cargo { manifest: String, message: String },
}

impl Remote {
    /// Parses an SSH target (`ssh://[user@]host[:port]/path` or `[user@]host:path`).
    ///
    /// Returns `Ok(None)` when `arg` is a local path, `Err(msg)` when an `ssh://` URL is
    /// malformed.
    pub fn parse(arg: &OsStr) -> Result<Option<Self>, String> {
        let Some(s) = arg.to_str() else {
            return Ok(None);
        };
        if let Some(rest) = s.strip_prefix("ssh://") {
            return parse_url(rest).map(Some);
        }
        Ok(parse_scp(s))
    }

    /// Canonical `ssh://` URI for `abs_path` (used as the store's project path and in errors).
    pub fn uri(&self, abs_path: &str) -> String {
        let authority = match self.dest.rsplit_once('@') {
            Some((user, host)) if host.contains(':') => format!("{user}@[{host}]"),
            None if self.dest.contains(':') => format!("[{}]", self.dest),
            _ => self.dest.clone(),
        };
        let port = self.port.map_or(String::new(), |p| format!(":{p}"));
        let slash = if abs_path.starts_with('/') { "" } else { "/" };
        format!("ssh://{authority}{port}{slash}{abs_path}")
    }

    /// Runs `cargo metadata` on the remote host, returning `(canonical_manifest, json_bytes)`.
    pub fn metadata(&self, flags: &[&str]) -> Result<(String, Vec<u8>), SshError> {
        let mut flag_args = String::new();
        for flag in flags {
            flag_args.push(' ');
            flag_args.push_str(&sh_quote(flag)?);
        }
        let quoted_path = sh_quote(&self.path)?;
        let script = format!(
            "\
set -eu
PATH=\"$HOME/.cargo/bin:$PATH\"
export PATH
CARGO=\"${{CARGO:-cargo}}\"
p={quoted_path}
case \"$p\" in
  '~') p=\"$HOME\" ;;
  '~/'*) p=\"$HOME/${{p#'~/'}}\" ;;
esac
if [ -d \"$p\" ]; then
  m=\"$p/Cargo.toml\"
else
  m=\"$p\"
fi
canon() {{
  if [ -L \"$1\" ]; then
    if command -v readlink >/dev/null 2>&1 && r=$(readlink -f \"$1\" 2>/dev/null); then
      printf '%s\\n' \"$r\"
      return
    fi
  fi
  d=$(dirname -- \"$1\")
  b=$(basename -- \"$1\")
  if [ -d \"$d\" ]; then
    ad=$(cd -- \"$d\" && pwd -P)
    if [ \"$ad\" = \"/\" ]; then
      printf '/%s\\n' \"$b\"
    else
      printf '%s/%s\\n' \"$ad\" \"$b\"
    fi
  else
    printf '%s\\n' \"$1\"
  fi
}}
m=$(canon \"$m\")
if ! command -v \"$CARGO\" >/dev/null 2>&1; then
  printf '%s: command not found\\n' \"$CARGO\" >&2
  exit 127
fi
printf '%s\\0' \"$m\"
exec \"$CARGO\" metadata --format-version 1 --manifest-path \"$m\"{flag_args}
"
        );
        let output = self.run(&script)?;
        if !output.status.success() {
            let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
            // OpenSSH exits 255 for transport/auth errors.
            if output.status.code() == Some(255) {
                return Err(SshError::Transport {
                    target: self.uri(&self.path),
                    message: if message.is_empty() {
                        "ssh connection failed".into()
                    } else {
                        message
                    },
                });
            }
            let manifest = output
                .stdout
                .split(|&b| b == 0)
                .next()
                .filter(|b| !b.is_empty())
                .and_then(|b| std::str::from_utf8(b).ok())
                .map(|m| self.uri(m))
                .unwrap_or_else(|| self.uri(&self.path));
            return Err(SshError::Cargo { manifest, message });
        }
        let Some(nul) = output.stdout.iter().position(|&b| b == 0) else {
            return Err(SshError::Transport {
                target: self.uri(&self.path),
                message: "unexpected response from remote host".into(),
            });
        };
        let manifest = std::str::from_utf8(&output.stdout[..nul])
            .map_err(|_| SshError::Transport {
                target: self.uri(&self.path),
                message: "non-UTF-8 remote manifest path".into(),
            })?
            .to_string();
        let json = output.stdout[nul + 1..].to_vec();
        Ok((manifest, json))
    }

    /// Walks and reads `.rs` sources for all `packages` in a single SSH round trip.
    pub fn fetch_sources(
        &self,
        target_dir: &str,
        packages: &[PackageRequest<'_>],
    ) -> Result<Vec<Vec<RemoteFile>>, SshError> {
        let target_dir = if target_dir == "/" {
            "/"
        } else {
            target_dir.trim_end_matches('/')
        };
        let mut script = format!(
            "\
set -u
TARGET_DIR={target_dir}
emit() {{
  f=\"$1\"
  if [ -r \"$f\" ] && [ ! -d \"$f\" ]; then
    if size=$(wc -c < \"$f\" 2>/dev/null); then
      printf 'F\\0%s\\0%s\\0' \"$f\" \"$size\"
      cat -- \"$f\"
    else
      printf 'E\\0%s\\0could not read file\\0' \"$f\"
    fi
  else
    printf 'E\\0%s\\0could not read file\\0' \"$f\"
  fi
}}
walk() {{
  (
    p=\"$1\"
    [ \"$p\" = \"/\" ] && p=\"\"
    for e in \"$p\"/* \"$p\"/.*.rs; do
      [ -e \"$e\" ] || continue
      [ -L \"$e\" ] && continue
      if [ -d \"$e\" ]; then
        b=$(basename -- \"$e\")
        case \"$b\" in .*) continue ;; esac
        [ \"$e\" = \"$TARGET_DIR\" ] && continue
        [ -e \"$e/Cargo.toml\" ] && continue
        walk \"$e\"
      elif [ -f \"$e\" ]; then
        case \"$e\" in
          *.rs) emit \"$e\" ;;
        esac
      fi
    done
  )
}}
",
            target_dir = sh_quote(target_dir)?,
        );
        for (i, pkg) in packages.iter().enumerate() {
            script.push_str(&format!("printf 'P\\0%s\\0' '{i}'\n"));
            script.push_str(&format!("walk {}\n", sh_quote(pkg.dir)?));
            for target in &pkg.targets {
                script.push_str(&format!("emit {}\n", sh_quote(target)?));
            }
        }
        let output = self.run(&script)?;
        if !output.status.success() {
            let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(SshError::Transport {
                target: self.uri(&self.path),
                message: if message.is_empty() {
                    format!("ssh exited with {}", output.status)
                } else {
                    message
                },
            });
        }
        parse_stream(&output.stdout, packages.len()).map_err(|message| SshError::Transport {
            target: self.uri(&self.path),
            message,
        })
    }

    fn run(&self, script: &str) -> Result<Output, SshError> {
        let ssh = env::var_os("SSH").unwrap_or_else(|| "ssh".into());
        let mut cmd = Command::new(&ssh);
        cmd.args(["-T", "-C"]);
        if let Some(port) = self.port {
            cmd.arg("-p").arg(port.to_string());
        }
        cmd.arg("--").arg(&self.dest).args(["sh", "-s"]);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| SshError::Transport {
            target: self.uri(&self.path),
            message: format!("{}: {e}", ssh.display()),
        })?;
        let mut stdin = child.stdin.take();
        let output = thread::scope(|s| {
            let writer = s.spawn(move || {
                if let Some(mut pipe) = stdin.take() {
                    let _ = pipe.write_all(script.as_bytes());
                }
            });
            let result = child.wait_with_output();
            let _ = writer.join();
            result
        });
        output.map_err(|e| SshError::Transport {
            target: self.uri(&self.path),
            message: e.to_string(),
        })
    }
}

impl fmt::Display for Remote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.uri(&self.path))
    }
}

fn parse_url(rest: &str) -> Result<Remote, String> {
    let Some((authority, tail)) = rest.split_once('/') else {
        return Err(format!(
            "ssh://{rest}: missing path (expected ssh://[user@]host[:port]/path)"
        ));
    };
    if authority.is_empty() {
        return Err(format!("ssh://{rest}: missing host"));
    }
    let (user, host_port) = match authority.rsplit_once('@') {
        Some(("", _)) => return Err(format!("ssh://{rest}: empty user")),
        Some((user, hp)) => (Some(user), hp),
        None => (None, authority),
    };
    let (host, port) = if let Some(after_open) = host_port.strip_prefix('[') {
        let Some((host, after_close)) = after_open.split_once(']') else {
            return Err(format!("ssh://{rest}: unclosed '[' in host"));
        };
        let port = match after_close {
            "" => None,
            s => match s.strip_prefix(':') {
                Some(p) => Some(parse_port(p, rest)?),
                None => return Err(format!("ssh://{rest}: invalid port `{after_close}`")),
            },
        };
        (host, port)
    } else if let Some((host, p)) = host_port.split_once(':') {
        if p.contains(':') {
            return Err(format!("ssh://{rest}: wrap IPv6 hosts in brackets"));
        }
        (host, Some(parse_port(p, rest)?))
    } else {
        (host_port, None)
    };
    if !valid_token(host) || user.is_some_and(|u| !valid_token(u)) {
        return Err(format!("ssh://{rest}: invalid host or user"));
    }
    let dest = match user {
        Some(u) => format!("{u}@{host}"),
        None => host.to_string(),
    };
    // Convention: `ssh://host/~/path` expands to `~/path` on the remote host.
    let path = if tail == "~" || tail.starts_with("~/") {
        tail.to_string()
    } else {
        format!("/{tail}")
    };
    Ok(Remote { dest, port, path })
}

fn parse_port(p: &str, rest: &str) -> Result<u16, String> {
    match p.parse::<u16>() {
        Ok(port) if port > 0 => Ok(port),
        _ => Err(format!("ssh://{rest}: invalid port `{p}`")),
    }
}

fn parse_scp(s: &str) -> Option<Remote> {
    if s.starts_with('/') || s.starts_with('\\') || s.starts_with('.') || s.contains("://") {
        return None;
    }
    let (before, after) = s.split_once(':')?;
    if before.is_empty() || after.is_empty() {
        return None;
    }
    if before.contains('/') || before.contains('\\') {
        return None;
    }
    // Leave Windows drive letters (`C:\...`, `C:/...`) as local paths.
    if before.len() == 1 && before.as_bytes()[0].is_ascii_alphabetic() {
        return None;
    }
    match before.rsplit_once('@') {
        Some((user, host)) if valid_token(user) && valid_token(host) => {}
        None if valid_token(before) => {}
        _ => return None,
    }
    // Prefer an existing local path over an implicit SCP target (`ssh://` disambiguates).
    if Path::new(s).exists() {
        return None;
    }
    Some(Remote {
        dest: before.to_string(),
        port: None,
        path: after.to_string(),
    })
}

fn valid_token(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn sh_quote(s: &str) -> Result<String, SshError> {
    if s.contains('\0') {
        return Err(SshError::Transport {
            target: s.to_string(),
            message: "path contains NUL byte".into(),
        });
    }
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    Ok(out)
}

fn parse_stream(bytes: &[u8], pkg_count: usize) -> Result<Vec<Vec<RemoteFile>>, String> {
    let mut out: Vec<Vec<RemoteFile>> = (0..pkg_count).map(|_| Vec::new()).collect();
    let mut seen: Vec<HashSet<String>> = (0..pkg_count).map(|_| HashSet::new()).collect();
    let mut current: Option<usize> = None;
    let mut pos = 0;

    let next_field = |pos: &mut usize| -> Result<&str, String> {
        let rest = bytes.get(*pos..).ok_or("truncated remote stream")?;
        let nul = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or("truncated remote stream")?;
        let field = std::str::from_utf8(&rest[..nul]).map_err(|_| "non-UTF-8 field in stream")?;
        *pos += nul + 1;
        Ok(field)
    };

    while pos < bytes.len() {
        let tag = next_field(&mut pos)?;
        match tag {
            "P" => {
                let idx: usize = next_field(&mut pos)?
                    .trim()
                    .parse()
                    .map_err(|_| "invalid package index in stream")?;
                if idx >= pkg_count {
                    return Err("package index out of range in stream".into());
                }
                current = Some(idx);
            }
            "F" => {
                let idx = current.ok_or("file record before package header")?;
                let path = next_field(&mut pos)?.to_string();
                let size: usize = next_field(&mut pos)?
                    .trim()
                    .parse()
                    .map_err(|_| "invalid file size in stream")?;
                let end = pos
                    .checked_add(size)
                    .filter(|&e| e <= bytes.len())
                    .ok_or("truncated file content in stream")?;
                let data = bytes[pos..end].to_vec();
                pos = end;
                if seen[idx].insert(path.clone()) {
                    out[idx].push(RemoteFile::Ok { path, bytes: data });
                }
            }
            "E" => {
                let idx = current.ok_or("error record before package header")?;
                let path = next_field(&mut pos)?.to_string();
                let message = next_field(&mut pos)?.to_string();
                if seen[idx].insert(path.clone()) {
                    out[idx].push(RemoteFile::Err { path, message });
                }
            }
            other => return Err(format!("unexpected stream tag `{other}`")),
        }
    }
    Ok(out)
}

/// Parent of a POSIX path (`/` for `/Cargo.toml`, `.` for bare `Cargo.toml`).
pub fn posix_parent(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/";
    }
    match trimmed.rsplit_once('/') {
        Some(("", _)) => "/",
        Some((parent, _)) => parent,
        None => ".",
    }
}

/// Last path component of a POSIX path, if any.
pub fn posix_file_name(path: &str) -> Option<&str> {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    Some(match trimmed.rsplit_once('/') {
        Some((_, name)) => name,
        None => trimmed,
    })
}

/// Joins a POSIX directory and child component.
pub fn posix_join(dir: &str, child: &str) -> String {
    let base = dir.trim_end_matches('/');
    if base.is_empty() {
        format!("/{child}")
    } else {
        format!("{base}/{child}")
    }
}

/// `path` relative to `base` for POSIX `/`-separated paths; `.` for `base` itself.
pub fn posix_relative(base: &str, path: &str) -> Option<String> {
    let base = base.trim_end_matches('/');
    let path = path.trim_end_matches('/');
    if base == path {
        return Some(".".into());
    }
    if base.is_empty() {
        return path.strip_prefix('/').map(ToString::to_string);
    }
    path.strip_prefix(base)
        .and_then(|rest| rest.strip_prefix('/'))
        .map(ToString::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Result<Option<Remote>, String> {
        Remote::parse(OsStr::new(s))
    }

    #[test]
    fn parses_ssh_urls() {
        assert_eq!(
            parse("ssh://vps/srv/app").unwrap(),
            Some(Remote {
                dest: "vps".into(),
                port: None,
                path: "/srv/app".into(),
            })
        );
        assert_eq!(
            parse("ssh://ubuntu@1.2.3.4:2222/home/ubuntu/repo").unwrap(),
            Some(Remote {
                dest: "ubuntu@1.2.3.4".into(),
                port: Some(2222),
                path: "/home/ubuntu/repo".into(),
            })
        );
        assert_eq!(
            parse("ssh://vps/~/code/crate").unwrap(),
            Some(Remote {
                dest: "vps".into(),
                port: None,
                path: "~/code/crate".into(),
            })
        );
        assert_eq!(
            parse("ssh://user@[::1]:2222/srv/app").unwrap(),
            Some(Remote {
                dest: "user@::1".into(),
                port: Some(2222),
                path: "/srv/app".into(),
            })
        );
        assert!(parse("ssh://vps").is_err());
        assert!(parse("ssh:///srv/app").is_err());
        assert!(parse("ssh://vps:0/srv/app").is_err());
        assert!(parse("ssh://-oBad=1/srv/app").is_err());
    }

    #[test]
    fn parses_scp_style_and_keeps_local_paths() {
        assert_eq!(
            parse("vps:/srv/app").unwrap(),
            Some(Remote {
                dest: "vps".into(),
                port: None,
                path: "/srv/app".into(),
            })
        );
        assert_eq!(
            parse("ubuntu@vps:~/code/app/Cargo.toml").unwrap(),
            Some(Remote {
                dest: "ubuntu@vps".into(),
                port: None,
                path: "~/code/app/Cargo.toml".into(),
            })
        );
        assert_eq!(parse(".").unwrap(), None);
        assert_eq!(parse("./foo:bar").unwrap(), None);
        assert_eq!(parse("/abs/foo:bar").unwrap(), None);
        assert_eq!(parse("C:\\Users\\app").unwrap(), None);
        assert_eq!(parse("C:/Users/app").unwrap(), None);
        assert_eq!(parse("-oHost:/path").unwrap(), None);
    }

    #[test]
    fn normalizes_uri_across_syntaxes() {
        let a = parse("vps:~/repo").unwrap().unwrap();
        let b = parse("ssh://vps/home/me/repo").unwrap().unwrap();
        assert_eq!(a.uri("/home/me/repo"), "ssh://vps/home/me/repo");
        assert_eq!(a.uri("/home/me/repo"), b.uri("/home/me/repo"));

        let v6 = parse("ssh://u@[::1]:2222/srv/app").unwrap().unwrap();
        assert_eq!(v6.uri("/srv/app"), "ssh://u@[::1]:2222/srv/app");
    }

    #[test]
    fn parses_framed_stream_and_deduplicates() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"P\x000\0");
        buf.extend_from_slice(b"F\0/r/src/lib.rs\0  12 \0fn main() {}");
        // Duplicate target emission should be ignored.
        buf.extend_from_slice(b"F\0/r/src/lib.rs\x0012\0fn main() {}");
        buf.extend_from_slice(b"E\0/r/src/bad.rs\0unreadable\0");
        let pkgs = parse_stream(&buf, 1).unwrap();
        assert_eq!(pkgs.len(), 1);
        assert_eq!(pkgs[0].len(), 2);
        match &pkgs[0][0] {
            RemoteFile::Ok { path, bytes } => {
                assert_eq!(path, "/r/src/lib.rs");
                assert_eq!(bytes, b"fn main() {}");
            }
            other => panic!("unexpected {other:?}"),
        }
        match &pkgs[0][1] {
            RemoteFile::Err { path, message } => {
                assert_eq!(path, "/r/src/bad.rs");
                assert_eq!(message, "unreadable");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn posix_helpers() {
        assert_eq!(posix_parent("/srv/app/Cargo.toml"), "/srv/app");
        assert_eq!(posix_parent("/Cargo.toml"), "/");
        assert_eq!(posix_file_name("/srv/app"), Some("app"));
        assert_eq!(posix_file_name("/"), None);
        assert_eq!(posix_join("/srv/app", "Cargo.toml"), "/srv/app/Cargo.toml");
        assert_eq!(posix_join("/", "Cargo.toml"), "/Cargo.toml");
        assert_eq!(
            posix_relative("/srv/app", "/srv/app/crates/cli/src/main.rs").as_deref(),
            Some("crates/cli/src/main.rs")
        );
        assert_eq!(posix_relative("/srv/app", "/srv/app").as_deref(), Some("."));
        assert_eq!(posix_relative("/srv/app", "/srv/app2/src/lib.rs"), None);
    }
}
