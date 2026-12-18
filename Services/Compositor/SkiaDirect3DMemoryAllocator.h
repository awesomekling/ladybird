/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#ifdef USE_DIRECTX

#    include <AK/Windows.h>
#    include <core/SkRefCnt.h>
#    include <d3d12.h>
#    include <dxgi.h>
#    include <gpu/ganesh/d3d/GrD3DTypes.h>

namespace Gfx {

sk_sp<GrD3DMemoryAllocator> create_skia_direct3d_memory_allocator(IDXGIAdapter&, ID3D12Device&);

}

#endif
