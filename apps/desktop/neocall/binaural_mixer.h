// Position the single remote voice before WebRTC takes its echo reference.
#pragma once

#include <atomic>

#include "api/audio/audio_frame.h"
#include "api/audio/audio_mixer.h"
#include "api/scoped_refptr.h"
#include "modules/audio_mixer/audio_mixer_impl.h"

#include "binaural_voice.h"

namespace neo::audio {

class BinauralMixer : public webrtc::AudioMixer {
public:
    bool AddSource(Source *source) override { return mixer_->AddSource(source); }
    void RemoveSource(Source *source) override { mixer_->RemoveSource(source); }

    // Worker thread only; increment even when two successive calls use the same
    // mode, so no previous caller's delay history can survive into a new call.
    void configureNextCall(int position) {
        const auto mode = position < 0 ? 1u : position > 0 ? 2u : 0u;
        settings_.store(((settings_.load(std::memory_order_relaxed) & ~3u) + 4u) | mode,
                        std::memory_order_relaxed);
    }

    void Mix(size_t channels, webrtc::AudioFrame *frame) override {
        mixer_->Mix(channels, frame);
        const auto cfg = settings_.load(std::memory_order_relaxed);
        if (generation_ != cfg) {
            renderer_.reset();
            generation_ = cfg;
        }
        const unsigned mode = cfg & 3u;
        // Never reinterpret mono as stereo, including device fallback and
        // unsupported formats. Preserve the frame exactly in ordinary calls.
        if (!mode || channels != 2 || frame->num_channels() != 2 || frame->muted()) {
            renderer_.reset();
            return;
        }
        // Keep WebRTC's frame metadata, channel layout and timestamp; only the
        // samples change. AEC sees this same frame before the device resamples it.
        renderer_.render(mode == 1u ? -1 : 1, 2, unsigned(frame->sample_rate_hz()),
                         frame->samples_per_channel(), frame->mutable_data());
    }

private:
    webrtc::scoped_refptr<webrtc::AudioMixer> mixer_ = webrtc::AudioMixerImpl::Create();
    std::atomic<unsigned> settings_{0};
    unsigned generation_ = 0;
    CallBinauralRenderer renderer_;
};

} // namespace neo::audio
