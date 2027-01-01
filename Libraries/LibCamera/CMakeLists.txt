# The protocols of the CameraServer in C++, for the server and the Browser. The renderer's client is in Rust
# (see Libraries/LibWeb/Bindings/Rust/src/media_capture/camera_server.rs).
set(SOURCES)

set(GENERATED_SOURCES
    CameraClientEndpoint.h
    CameraServerEndpoint.h
    CameraTypes.h
    ../../Services/CameraServer/CameraServerControlClientEndpoint.h
    ../../Services/CameraServer/CameraServerControlEndpoint.h
)

compile_ipc(CameraClient.ipc CameraClientEndpoint.h)
compile_ipc(CameraServer.ipc CameraServerEndpoint.h)
compile_ipc(CameraTypes.ipc CameraTypes.h)
compile_ipc(../../Services/CameraServer/CameraServerControl.ipc ../../Services/CameraServer/CameraServerControlEndpoint.h)
compile_ipc(../../Services/CameraServer/CameraServerControlClient.ipc ../../Services/CameraServer/CameraServerControlClientEndpoint.h)

ladybird_lib(LibCamera camera)
target_link_libraries(LibCamera PRIVATE LibCore LibIPC)
