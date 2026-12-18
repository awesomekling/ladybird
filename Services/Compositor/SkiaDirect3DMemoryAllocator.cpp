/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// Adapted from Skia's GrD3DAMDMemoryAllocator (Copyright 2020 Google LLC, BSD-3-Clause), which Skia's public API does
// not let us configure.

#define AK_DONT_REPLACE_STD

// NB: This comes with newer Direct3D headers than the Windows SDK has, which have to come first to be the ones used.
// clang-format off
#include <D3D12MemAlloc.h>
// clang-format on

#include <AK/StdLibExtras.h>
#include <AK/kmalloc.h>
#include <Compositor/SkiaDirect3DMemoryAllocator.h>

namespace Gfx {

// The allocator places resources in heaps that it shares between them, of an eighth, a quarter and a half of this
// size before it makes them this large. A heap that holds buffers is mapped into this process as a whole, and stays so
// while one buffer in it is alive. Skia's own allocator leaves the size at 64 MiB, so a few vertex and upload buffers
// kept heaps of 8, 16, 32 and 64 MiB resident.
static constexpr u64 preferred_heap_size = 4 * MiB;

class SkiaDirect3DMemoryAllocator final : public GrD3DMemoryAllocator {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit SkiaDirect3DMemoryAllocator(D3D12MA::Allocator* allocator)
        : m_allocator(allocator)
    {
    }

    ~SkiaDirect3DMemoryAllocator() override
    {
        m_allocator->Release();
    }

    gr_cp<ID3D12Resource> createResource(D3D12_HEAP_TYPE heap_type, D3D12_RESOURCE_DESC const* description, D3D12_RESOURCE_STATES initial_state, sk_sp<GrD3DAlloc>* allocation, D3D12_CLEAR_VALUE const* clear_value) override
    {
        D3D12MA::ALLOCATION_DESC allocation_description = {};
        allocation_description.HeapType = heap_type;

        gr_cp<ID3D12Resource> resource;
        D3D12MA::Allocation* d3d12ma_allocation = nullptr;
        if (FAILED(m_allocator->CreateResource(&allocation_description, description, initial_state, clear_value, &d3d12ma_allocation, IID_PPV_ARGS(&resource))))
            return nullptr;

        allocation->reset(new Allocation(d3d12ma_allocation));
        return resource;
    }

    gr_cp<ID3D12Resource> createAliasingResource(sk_sp<GrD3DAlloc>& allocation, uint64_t local_offset, D3D12_RESOURCE_DESC const* description, D3D12_RESOURCE_STATES initial_state, D3D12_CLEAR_VALUE const* clear_value) override
    {
        auto* d3d12ma_allocation = static_cast<Allocation&>(*allocation).allocation;
        gr_cp<ID3D12Resource> resource;
        if (FAILED(m_allocator->CreateAliasingResource(d3d12ma_allocation, local_offset, description, initial_state, clear_value, IID_PPV_ARGS(&resource))))
            return nullptr;
        return resource;
    }

private:
    struct Allocation final : public GrD3DAlloc {
        AK_ALLOC_WITH_KMALLOC;

        explicit Allocation(D3D12MA::Allocation* allocation)
            : allocation(allocation)
        {
        }

        ~Allocation() override
        {
            allocation->Release();
        }

        D3D12MA::Allocation* allocation { nullptr };
    };

    D3D12MA::Allocator* m_allocator { nullptr };
};

sk_sp<GrD3DMemoryAllocator> create_skia_direct3d_memory_allocator(IDXGIAdapter& adapter, ID3D12Device& device)
{
    D3D12MA::ALLOCATOR_DESC description = {};
    description.pAdapter = &adapter;
    description.pDevice = &device;
    description.PreferredBlockSize = preferred_heap_size;

    D3D12MA::Allocator* allocator = nullptr;
    if (FAILED(D3D12MA::CreateAllocator(&description, &allocator)))
        return nullptr;
    return sk_sp<GrD3DMemoryAllocator>(new SkiaDirect3DMemoryAllocator(allocator));
}

}
