/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/FFmpeg/FFmpegChannelLayout.h>
#include <LibTest/TestCase.h>

TEST_CASE(top_side_speakers_are_ffmpegs_top_side_channels)
{
    auto channel_map = Audio::ChannelMap(
        Audio::Channel::FrontLeft,
        Audio::Channel::FrontRight,
        Audio::Channel::FrontCenter,
        Audio::Channel::LowFrequency,
        Audio::Channel::BackLeft,
        Audio::Channel::BackRight,
        Audio::Channel::TopSideLeft,
        Audio::Channel::TopSideRight);
    auto layout = MUST(Media::FFmpeg::FFmpegChannelLayout::from_channel_map(Media::FFmpeg::FFmpegFunctions::bundled(), channel_map));
    EXPECT_EQ(layout.layout().order, AV_CHANNEL_ORDER_NATIVE);
    if (layout.layout().order != AV_CHANNEL_ORDER_NATIVE)
        return;
    EXPECT_EQ(layout.layout().u.mask, AV_CH_LAYOUT_5POINT1_BACK | AV_CH_TOP_SIDE_LEFT | AV_CH_TOP_SIDE_RIGHT);
    EXPECT_EQ(TRY_OR_FAIL(layout.to_channel_map()), channel_map);
}

TEST_CASE(a_channel_map_ending_in_one_unknown_channel_becomes_a_custom_layout)
{
    auto channel_map = Audio::ChannelMap(Audio::Channel::FrontLeft, Audio::Channel::FrontRight, Audio::Channel::Unknown);
    auto layout = MUST(Media::FFmpeg::FFmpegChannelLayout::from_channel_map(Media::FFmpeg::FFmpegFunctions::bundled(), channel_map));
    EXPECT_EQ(layout.layout().order, AV_CHANNEL_ORDER_CUSTOM);
    EXPECT_EQ(layout.layout().nb_channels, 3);
    if (layout.layout().order != AV_CHANNEL_ORDER_CUSTOM || layout.layout().nb_channels != 3)
        return;
    EXPECT_EQ(layout.layout().u.map[0].id, AV_CHAN_FRONT_LEFT);
    EXPECT_EQ(layout.layout().u.map[1].id, AV_CHAN_FRONT_RIGHT);
    EXPECT_EQ(layout.layout().u.map[2].id, AV_CHAN_UNKNOWN);
}
