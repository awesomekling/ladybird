/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Function.h>
#include <AK/ScopeGuard.h>
#include <LibCore/File.h>
#include <LibFileSystem/FileSystem.h>
#include <LibTest/TestCase.h>
#include <Store/Sandbox.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

// These tests apply the real sandbox of the store process in a child process. Pages of a site talk to it directly, so
// one that takes it over must not reach what any other site stores.

struct Sites {
    ByteString root;
    ByteString own;
    ByteString other;
};

static void expect_in_store_sandbox(Function<bool(Sites const&)> const& body)
{
    char root_template[] = "/tmp/ladybird-storage-sandbox-XXXXXX";
    VERIFY(mkdtemp(root_template));
    Sites sites { root_template, ByteString::formatted("{}/own", root_template), ByteString::formatted("{}/other", root_template) };
    ScopeGuard remove_root = [&] { MUST(FileSystem::remove(sites.root, FileSystem::RecursionMode::Allowed)); };
    for (auto const& site : { sites.own, sites.other }) {
        VERIFY(mkdir(site.characters(), 0700) == 0);
        auto file = MUST(Core::File::open(ByteString::formatted("{}/IndexedDB.db", site), Core::File::OpenMode::Write));
        MUST(file->write_until_depleted("databases"sv.bytes()));
    }

    auto child = fork();
    VERIFY(child >= 0);
    if (child == 0) {
        rlimit limit { 0, 0 };
        setrlimit(RLIMIT_CORE, &limit);
        if (Store::apply_sandbox({}, sites.own.view()).is_error())
            _exit(2);
        _exit(body(sites) ? 0 : 1);
    }

    int status = 0;
    VERIFY(waitpid(child, &status, 0) == child);
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

static bool can_open(ByteString const& path, int flags)
{
    auto fd = open(path.characters(), flags | O_CLOEXEC, 0600);
    if (fd < 0)
        return false;
    close(fd);
    return true;
}

TEST_CASE(store_process_reads_and_writes_the_files_of_its_site)
{
    expect_in_store_sandbox([](auto const& sites) {
        return can_open(ByteString::formatted("{}/IndexedDB.db", sites.own), O_RDWR)
            && can_open(ByteString::formatted("{}/new", sites.own), O_RDWR | O_CREAT);
    });
}

TEST_CASE(store_process_cannot_open_the_files_of_another_site)
{
    expect_in_store_sandbox([](auto const& sites) {
        return !can_open(ByteString::formatted("{}/IndexedDB.db", sites.other), O_RDONLY)
            && !can_open(ByteString::formatted("{}/IndexedDB.db", sites.other), O_WRONLY)
            && !can_open(ByteString::formatted("{}/new", sites.other), O_RDWR | O_CREAT)
            && !can_open(ByteString::formatted("{}/../other/IndexedDB.db", sites.own), O_RDONLY);
    });
}

TEST_CASE(store_process_cannot_tell_which_sites_there_are)
{
    expect_in_store_sandbox([](auto const& sites) {
        return !can_open(sites.root, O_RDONLY | O_DIRECTORY) && !can_open(sites.other, O_RDONLY | O_DIRECTORY);
    });
}

TEST_CASE(store_process_cannot_move_or_delete_the_files_of_another_site)
{
    expect_in_store_sandbox([](auto const& sites) {
        auto file = ByteString::formatted("{}/IndexedDB.db", sites.other);
        auto stolen = ByteString::formatted("{}/stolen", sites.own);
        return rename(file.characters(), stolen.characters()) != 0 && unlink(file.characters()) != 0;
    });
}
