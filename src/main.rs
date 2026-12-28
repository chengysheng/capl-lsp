//! capl-lsp: a lightweight language server for Vector CAPL.
//!
//! Currently it implements `textDocument/definition` for CAPL functions, test
//! cases and test functions, searching the current file, `#include`d files and
//! the workspace.

mod capl;
mod server;
mod text;

use std::path::PathBuf;

use lsp_server::{Connection, Message, Notification, Request, Response};
use lsp_types::{
    notification::{
        DidChangeTextDocument, DidCloseTextDocument, DidOpenTextDocument, Notification as _,
    },
    request::{GotoDefinition, Request as _},
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    GotoDefinitionParams, InitializeParams, InitializeResult, OneOf, ServerCapabilities,
    ServerInfo, TextDocumentSyncCapability, TextDocumentSyncKind,
};
use server::ServerState;

const METHOD_NOT_FOUND: i32 = -32601;
const INVALID_PARAMS: i32 = -32602;

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (connection, io_threads) = Connection::stdio();
    let (initialize_id, initialize_params) = connection.initialize_start()?;
    let params: InitializeParams = serde_json::from_value(initialize_params)?;
    let workspace_root = workspace_root_from(&params);

    let capabilities = ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL)),
        definition_provider: Some(OneOf::Left(true)),
        ..ServerCapabilities::default()
    };
    let initialize_result = InitializeResult {
        capabilities,
        server_info: Some(ServerInfo {
            name: "capl-lsp".to_string(),
            version: Some(env!("CARGO_PKG_VERSION").to_string()),
        }),
    };
    connection.initialize_finish(initialize_id, serde_json::to_value(initialize_result)?)?;

    let mut state = ServerState::new(workspace_root);
    for message in &connection.receiver {
        match message {
            Message::Request(request) => {
                if connection.handle_shutdown(&request)? {
                    return Ok(());
                }
                handle_request(&connection, &state, request)?;
            }
            Message::Notification(notification) => handle_notification(&mut state, &notification),
            Message::Response(_) => {}
        }
    }
    io_threads.join()?;
    Ok(())
}

fn workspace_root_from(params: &InitializeParams) -> Option<PathBuf> {
    #[allow(deprecated)]
    if let Some(root_uri) = &params.root_uri {
        if let Some(path) = text::uri_to_path(root_uri) {
            return Some(path);
        }
    }
    params
        .workspace_folders
        .as_ref()?
        .first()
        .and_then(|folder| text::uri_to_path(&folder.uri))
}

fn handle_notification(state: &mut ServerState, notification: &Notification) {
    match notification.method.as_str() {
        DidOpenTextDocument::METHOD => {
            if let Ok(params) =
                serde_json::from_value::<DidOpenTextDocumentParams>(notification.params.clone())
            {
                state.set_document(&params.text_document.uri, params.text_document.text);
            }
        }
        DidChangeTextDocument::METHOD => {
            if let Ok(params) =
                serde_json::from_value::<DidChangeTextDocumentParams>(notification.params.clone())
            {
                if let Some(change) = params.content_changes.into_iter().last() {
                    state.set_document(&params.text_document.uri, change.text);
                }
            }
        }
        DidCloseTextDocument::METHOD => {
            if let Ok(params) =
                serde_json::from_value::<DidCloseTextDocumentParams>(notification.params.clone())
            {
                state.close_document(&params.text_document.uri);
            }
        }
        _ => {}
    }
}

fn handle_request(
    connection: &Connection,
    state: &ServerState,
    request: Request,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let response = if request.method == GotoDefinition::METHOD {
        match serde_json::from_value::<GotoDefinitionParams>(request.params) {
            Ok(params) => Response::new_ok(request.id, state.goto_definition(params)),
            Err(error) => Response::new_err(request.id, INVALID_PARAMS, error.to_string()),
        }
    } else {
        Response::new_err(
            request.id,
            METHOD_NOT_FOUND,
            format!("unsupported request: {}", request.method),
        )
    };
    connection.sender.send(Message::Response(response))?;
    Ok(())
}
