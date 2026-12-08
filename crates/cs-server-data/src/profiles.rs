//! Role of server profile files (PKG-034, Q-1532).

use cs_pack_core::Role;

/// Every profile file under this folder has role `server`, whatever the package declares.
pub const WORLD_PREFIX: &str = "profile/world/";

/// Whether an asset is a server profile file.
#[must_use]
pub fn is_world_file(id: &str) -> bool {
    id.starts_with(WORLD_PREFIX)
}

/// The role a profile asset must have, or why its role is refused.
///
/// `declared` is the role a package gives the file explicitly, `None` when it gives none.
///
/// # Errors
/// A `profile/world/` file declared `both` or `client`.
pub fn world_file_role(id: &str, declared: Option<Role>) -> Result<Option<Role>, String> {
    if !is_world_file(id) {
        return Ok(declared);
    }
    match declared {
        None | Some(Role::Server) => Ok(Some(Role::Server)),
        Some(role) => Err(format!(
            "files under {WORLD_PREFIX} have role server (PKG-034), declared {role}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkg_034_world_files_are_server_and_refuse_other_declarations() {
        let world = "profile/world/boards.toml";
        assert_eq!(world_file_role(world, None), Ok(Some(Role::Server)));
        assert_eq!(world_file_role(world, Some(Role::Server)), Ok(Some(Role::Server)));
        for role in [Role::Both, Role::Client] {
            let error = world_file_role(world, Some(role)).unwrap_err();
            assert_eq!(
                error,
                format!("files under profile/world/ have role server (PKG-034), declared {role}")
            );
        }
        for (id, role) in [
            ("profile/boards.toml", Some(Role::Both)),
            ("profile/boards.toml", None),
            ("profile/ui/boards.toml", Some(Role::Client)),
        ] {
            assert_eq!(world_file_role(id, role), Ok(role), "{id}");
        }
    }
}
