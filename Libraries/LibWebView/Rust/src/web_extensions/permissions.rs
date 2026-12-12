/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The permissions API, which tells an extension which permissions it has.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions

use libwebcommon_rust::web_extensions::match_pattern::MatchPattern;
use serde_json::{Value, json};

use super::manifest::Permissions;

/// The most API permissions or origins that a call names.
const MAX_NAMES: usize = 1024;

/// Runs the function of the permissions API with its arguments, given the permissions that the extension has, and those
/// that its manifest names as optional.
// NB: No optional permission is ever granted, as the browser has no prompt for them yet, and the permissions that the
//     extension has can never be removed, so the permissions of the extension never change.
pub fn handle(
    granted: &Permissions,
    optional: &Permissions,
    function: &str,
    arguments: &[Value],
) -> Result<Value, String> {
    match (function, arguments) {
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/request
        // FIXME: Ask the user for the optional permissions that the extension does not have.
        ("request", [permissions]) => {
            let (api, origins) = read(permissions)?;
            let is_named = |granted: &Permissions| {
                api.iter().all(|name| granted.api.iter().any(|granted| granted == name))
                    && origins.iter().all(|origin| grants_origin(granted, origin))
            };
            let is_declared = api
                .iter()
                .all(|name| granted.api.iter().chain(&optional.api).any(|declared| declared == name))
                && origins
                    .iter()
                    .all(|origin| grants_origin(granted, origin) || grants_origin(optional, origin));
            if !is_declared {
                return Err("Only permissions that the manifest names may be requested".to_owned());
            }
            Ok(Value::Bool(is_named(granted)))
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/remove
        ("remove", [permissions]) => {
            let (api, origins) = read(permissions)?;
            if api.iter().any(|name| granted.api.iter().any(|granted| granted == name))
                || origins.iter().any(|origin| grants_origin(granted, origin))
            {
                return Err("The permissions that the extension was installed with cannot be removed".to_owned());
            }
            Ok(Value::Bool(false))
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/getAll
        ("getAll", []) => Ok(json!({ "permissions": granted.api, "origins": granted.hosts })),
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/contains
        ("contains", [permissions]) => {
            let (api, origins) = read(permissions)?;
            Ok(Value::Bool(
                api.iter().all(|name| granted.api.iter().any(|granted| granted == name))
                    && origins.iter().all(|origin| grants_origin(granted, origin)),
            ))
        }
        _ => Err("Wrong number of arguments".to_owned()),
    }
}

/// The API permissions and the origins of a permissions object.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/permissions/Permissions
fn read(permissions: &Value) -> Result<(Vec<&str>, Vec<MatchPattern>), String> {
    let Value::Object(permissions) = permissions else {
        return Err("The permissions are not an object".to_owned());
    };
    let names = |key: &str| -> Result<Vec<&str>, String> {
        match permissions.get(key) {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(names)) if names.len() <= MAX_NAMES => names
                .iter()
                .map(|name| name.as_str().ok_or_else(|| format!("The {key} are not strings")))
                .collect(),
            Some(_) => Err(format!("The {key} are not a list of strings")),
        }
    };
    let api = names("permissions")?;
    let origins = names("origins")?
        .iter()
        .map(|origin| MatchPattern::parse(origin).map_err(|_| "An origin is not a match pattern".to_owned()))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((api, origins))
}

/// Whether the host permissions grant the hosts of the origin. A host permission that is not valid grants nothing.
fn grants_origin(permissions: &Permissions, origin: &MatchPattern) -> bool {
    permissions
        .hosts
        .iter()
        .filter_map(|host| MatchPattern::parse(host).ok())
        .any(|host| host.grants_hosts_of(origin))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn granted() -> Permissions {
        Permissions {
            api: vec!["storage".to_owned(), "tabs".to_owned()],
            hosts: vec!["https://*.example.com/*".to_owned()],
        }
    }

    fn optional() -> Permissions {
        Permissions {
            api: vec!["cookies".to_owned()],
            hosts: vec!["https://example.org/*".to_owned()],
        }
    }

    #[test]
    fn only_the_permissions_that_the_extension_has_are_given_by_a_request() {
        let request = |permissions: Value| handle(&granted(), &optional(), "request", &[permissions]);
        assert_eq!(request(json!({ "permissions": ["storage"] })), Ok(json!(true)));
        assert_eq!(request(json!({ "permissions": ["cookies"] })), Ok(json!(false)));
        assert_eq!(
            request(json!({ "origins": ["https://example.org/a"] })),
            Ok(json!(false))
        );
        assert!(request(json!({ "permissions": ["history"] })).is_err());
        assert!(request(json!({ "origins": ["https://example.net/*"] })).is_err());
    }

    #[test]
    fn no_permission_is_removed() {
        let remove = |permissions: Value| handle(&granted(), &optional(), "remove", &[permissions]);
        assert_eq!(remove(json!({ "permissions": ["cookies"] })), Ok(json!(false)));
        assert!(remove(json!({ "permissions": ["storage"] })).is_err());
        assert!(remove(json!({ "origins": ["https://a.example.com/*"] })).is_err());
    }

    #[test]
    fn contains_asks_for_every_permission_and_origin() {
        let contains = |permissions: Value| handle(&granted(), &optional(), "contains", &[permissions]);
        assert_eq!(contains(json!({})), Ok(json!(true)));
        assert_eq!(contains(json!({ "permissions": ["storage"] })), Ok(json!(true)));
        assert_eq!(
            contains(json!({ "permissions": ["storage", "cookies"] })),
            Ok(json!(false))
        );
        assert_eq!(
            contains(json!({ "origins": ["https://a.example.com/*"] })),
            Ok(json!(true))
        );
        assert_eq!(
            contains(json!({ "origins": ["https://example.org/*"] })),
            Ok(json!(false))
        );
        assert!(contains(json!({ "origins": ["not a pattern"] })).is_err());
        assert!(contains(json!({ "permissions": [1] })).is_err());
        assert!(contains(json!("storage")).is_err());
    }

    #[test]
    fn get_all_gives_the_granted_permissions() {
        assert_eq!(
            handle(&granted(), &optional(), "getAll", &[]),
            Ok(json!({ "permissions": ["storage", "tabs"], "origins": ["https://*.example.com/*"] }))
        );
    }
}
