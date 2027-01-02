/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/String.h>
#include <UI/Qt/HubConnection.h>

namespace Ladybird {

// Asks the user what ssh wants to know to connect to a proxy, and gives the Hub the answer.
void show_ssh_prompt(Hub::SshPrompt const&, IPC::Reply<bool, String>);

}
