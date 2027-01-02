/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The commands on the dialog that blocks the current top-level browsing context,
//! https://w3c.github.io/webdriver/#user-prompts

use ak::{Span, Utf16String};
use libjs_rust::api::{Trace, Vm};

use crate::bindings::promise::{OnceSteps, WaitingSteps};
use crate::infra::json::utf16_string_of_utf8;
use crate::ipc_types::web_content_client::messages::DidRequestSetPromptText;
use crate::page::dialogs::PendingDialog;
use crate::webdriver::commands::{Command, CommandResult, string};
use crate::webdriver::json::{ErrorCode, Json, WebDriverError};

pub(super) enum UserPromptEndpoint {
    Dismiss,
    Accept,
    GetText,
    SendText(Vec<u8>),
}

#[derive(Clone, Trace)]
struct CompleteCommand(Command);

impl WaitingSteps for CompleteCommand {
    fn run(self, _: &Vm) {
        self.0.complete(Ok(Json::Null));
    }
}

pub(super) fn perform_on_user_prompt(vm: &Vm, command: &Command, endpoint: &UserPromptEndpoint) -> CommandResult {
    // 2. If there is no current user prompt, return error with error code no such alert.
    let page = command.page;
    let (kind, message) = page
        .pending_dialog()
        .ok_or_else(|| WebDriverError::new(ErrorCode::NoSuchAlert, "No user dialog is currently open"))?;

    let close = |accept| {
        let steps = OnceSteps::new(vm, CompleteCommand(command.clone()));
        page.close_pending_dialog(vm, accept, steps);
        Ok(None)
    };
    match endpoint {
        // https://w3c.github.io/webdriver/#dismiss-alert
        // 3. Dismiss the current user prompt.
        // 4. Return success with data null.
        UserPromptEndpoint::Dismiss => close(false),
        // https://w3c.github.io/webdriver/#accept-alert
        // 3. Accept the current user prompt.
        // 4. Return success with data null.
        UserPromptEndpoint::Accept => close(true),
        // https://w3c.github.io/webdriver/#get-alert-text
        UserPromptEndpoint::GetText => {
            // 3. Let message be the text message associated with the current user prompt, or otherwise be null.
            // 4. Return success with data message.
            Ok(Some(if message.is_empty() {
                Json::Null
            } else {
                string(&message)
            }))
        }
        // https://w3c.github.io/webdriver/#send-alert-text
        UserPromptEndpoint::SendText(text) => {
            // 5. Run the substeps of the first matching current user prompt:
            match kind {
                // -> alert
                // -> confirm
                PendingDialog::Alert | PendingDialog::Confirm => {
                    // Return error with error code element not interactable.
                    let message = "Only prompt dialogs may receive text";
                    return Err(WebDriverError::new(ErrorCode::ElementNotInteractable, message));
                }

                // -> prompt
                // Do nothing.
                PendingDialog::Prompt => {}

                // -> Otherwise
                PendingDialog::BeforeUnload | PendingDialog::None => {
                    // Return error with error code unsupported operation.
                    return Err(WebDriverError::new(
                        ErrorCode::UnsupportedOperation,
                        "Unknown dialog type",
                    ));
                }
            }

            // 6. Perform user agent dependent steps to set the value of current user prompt’s text field to text.
            let text: Utf16String = utf16_string_of_utf8(Span::new(text));
            page.client.post_to_browser(DidRequestSetPromptText {
                page_id: page.client.id(),
                message: (&text).into(),
            });

            // 7. Return success with data null.
            Ok(Some(Json::Null))
        }
    }
}
