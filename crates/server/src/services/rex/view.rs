//! Reading a session's layout and finding things in it.

use rex::Client;
use serde_json::{Value, json};

use super::error::RexError;
use super::ownership::Ownership;
use super::rpc::timed;

pub(super) async fn read_view(
    client: &Client,
    id: &str,
    store: &Ownership,
) -> Result<Value, RexError> {
    read_host_view(client, id, store.server_id()?).await
}

pub(super) async fn read_host_view(
    client: &Client,
    id: &str,
    host: &str,
) -> Result<Value, RexError> {
    // This is a fixed SDK method, not user-controlled RPC passthrough. Retain unknown
    // fields, block flavors and layer kinds instead of reserializing lossy SDK types.
    let view = timed(client.call_raw("session.view", json!({ "session_id": id })))
        .await?
        .payload;
    if !view.is_object() || view["session_id"].as_str() != Some(id) {
        return Err(RexError::Connection);
    }
    // Native Rex clients may place remote-account blocks into an owned session.
    // Never expose or operate those blocks via this account's control connection.
    if layers(&view)
        .flat_map(|layer| layer["blocks"].as_array().into_iter().flatten())
        .any(|block| block["host_id"].as_str() != Some(host))
    {
        return Err(RexError::Conflict);
    }
    Ok(view)
}

pub(super) fn find_window<'a>(view: &'a Value, id: &str) -> Result<&'a Value, RexError> {
    view["windows"]
        .as_array()
        .and_then(|windows| {
            windows
                .iter()
                .find(|window| window["window_id"].as_str() == Some(id))
        })
        .ok_or(RexError::NotFound)
}

fn layers(view: &Value) -> impl Iterator<Item = &Value> {
    view["windows"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|window| window["layers"].as_array().into_iter().flatten())
}

pub(super) fn find_block<'a>(view: &'a Value, id: &str) -> Result<&'a Value, RexError> {
    layers(view)
        .flat_map(|layer| layer["blocks"].as_array().into_iter().flatten())
        .find(|block| block["block_id"].as_str() == Some(id))
        .ok_or(RexError::NotFound)
}

pub(super) fn same_layer(view: &Value, before: &str, after: &str) -> bool {
    layers(view).any(|layer| {
        let blocks = layer["blocks"].as_array();
        blocks.is_some_and(|blocks| {
            blocks
                .iter()
                .any(|block| block["block_id"].as_str() == Some(before))
                && blocks
                    .iter()
                    .any(|block| block["block_id"].as_str() == Some(after))
        })
    })
}

pub(super) fn require_native_owner(block: &Value, client_id: &str) -> Result<(), RexError> {
    match &block["owner"] {
        Value::Null => Ok(()),
        Value::String(owner) if owner == client_id => Ok(()),
        _ => Err(RexError::Conflict),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_must_be_in_the_owned_view_and_native_owners_are_not_stolen() {
        let view = json!({"windows":[{"window_id":"w","layers":[{"kind":"future","blocks":[{"block_id":"b","owner":"native"}]}]}]});
        assert!(find_block(&view, "forged").is_err());
        assert!(require_native_owner(find_block(&view, "b").expect("block"), "wetty").is_err());
        assert_eq!(view["windows"][0]["layers"][0]["kind"], "future");
    }
}
