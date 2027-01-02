set(CMAKE_AUTOMOC OFF)
set(CMAKE_AUTORCC OFF)
set(CMAKE_AUTOUIC OFF)

import_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME store_service FEATURES allocator)
test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME store_service)
# The crate calls into the C++ event loop, and into what liburl_rust leans on, through their C interfaces.
target_link_libraries(store_service INTERFACE LibCore LibURL LibUnicode LibRegex)
if (CMAKE_VERSION VERSION_GREATER_EQUAL 4.3.1)
    target_link_libraries(store_service INTERFACE SQLite3::SQLite3)
else()
    target_link_libraries(store_service INTERFACE SQLite::SQLite3)
endif()

add_executable(Store main.cpp)

if (LINUX)
    target_sources(Store PRIVATE SandboxLinux.cpp)
elseif (APPLE)
    target_sources(Store PRIVATE SandboxMacOS.cpp)
endif()

target_include_directories(Store PRIVATE ${LADYBIRD_SOURCE_DIR}/Services/)

target_link_libraries(Store PRIVATE store_service LibCore LibMain LibSandbox)

if (WIN32)
    ladybird_windows_bin(Store CONSOLE)
    # The transport of the crate has handles duplicated through the handle broker of LibIPC.
    target_link_libraries(Store PRIVATE LibIPC)
endif()

set_target_properties(Store PROPERTIES OUTPUT_NAME ladybird-store)
ladybird_sign_helper_process(Store)
