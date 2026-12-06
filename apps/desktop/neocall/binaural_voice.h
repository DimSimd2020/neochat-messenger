// Receiver-side binaural voice rendering; independent of WebRTC and Qt.
#pragma once

#include <algorithm>
#include <array>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <optional>

namespace neo::audio {

class BinauralVoice {
public:
    // Only the audio thread may call these methods. A device callback must
    // snapshot any UI-owned setting before calling setPosition().
    explicit BinauralVoice(unsigned sampleRate)
        : rate_(std::clamp(sampleRate, 8000u, 96000u)),
          smooth_(coefficient(0.010f, rate_)),
          lowpass_(1.f - std::exp(-2.f * pi * 1100.f / float(rate_))) {}

    // Horizontal head-relative angle; positive is right. Distance is a
    // local playback choice, never inferred from or sent to the peer.
    void setPosition(float azimuthDegrees, float distanceMetres) {
        const float angle = std::isfinite(azimuthDegrees) ? std::clamp(azimuthDegrees, -90.f, 90.f) : 0.f;
        const float metres = std::isfinite(distanceMetres) ? std::clamp(distanceMetres, 1.f, 8.f) : 1.f;
        targetSide_ = std::sin(angle * pi / 180.f);
        targetGain_ = 1.f / metres;
    }

    // Non-overlapping buffers: mono signed 16-bit PCM input and stereo
    // signed 16-bit PCM output in L,R order. No allocation or locks.
    void process(const std::int16_t *mono, std::int16_t *stereo, std::size_t frames) {
        for (std::size_t i = 0; i < frames; ++i) {
            side_ += smooth_ * (targetSide_ - side_);
            gain_ += smooth_ * (targetGain_ - gain_);
            history_[head_] = float(mono[i]);
            const float delay = 0.00065f * float(rate_) * side_;
            const float leftFar = std::max(side_, 0.f);
            const float rightFar = std::max(-side_, 0.f);
            stereo[i * 2] = ear(std::max(delay, 0.f), leftFar, leftLow_);
            stereo[i * 2 + 1] = ear(std::max(-delay, 0.f), rightFar, rightLow_);
            head_ = (head_ + 1) & (history_.size() - 1);
        }
    }

private:
    static constexpr float pi = 3.14159265358979323846f;

    static float coefficient(float seconds, unsigned rate) {
        return 1.f - std::exp(-1.f / (seconds * float(rate)));
    }

    std::int16_t ear(float delay, float farAmount, float &low) const {
        const auto whole = static_cast<std::size_t>(delay);
        const auto mask = history_.size() - 1;
        const float a = history_[(head_ - whole) & mask];
        const float b = history_[(head_ - whole - 1) & mask];
        const float direct = a + (delay - float(whole)) * (b - a);
        low += lowpass_ * (direct - low);
        const float shadow = 0.8f * farAmount;
        const float sample = gain_ * (direct + shadow * (low - direct));
        return static_cast<std::int16_t>(std::clamp(std::lround(sample), -32768l, 32767l));
    }

    unsigned rate_;
    float smooth_, lowpass_;
    float targetSide_ = 0.f, targetGain_ = 1.f;
    float side_ = 0.f, gain_ = 1.f, leftLow_ = 0.f, rightLow_ = 0.f;
    // 0.65 ms at 96 kHz is at most 62.4 samples; interpolation needs one more.
    std::array<float, 128> history_{};
    std::size_t head_ = 0;
};

// Converts the existing call stereo frame in place only when the device
// actually requests stereo; ordinary and mismatched frames pass untouched.
class CallBinauralRenderer {
public:
    void reset() { voice_.reset(); }

    void render(int position, unsigned channels, unsigned rate, std::size_t count,
                std::int16_t *samples) {
        if (!position || channels != 2 || rate < 8000 || rate > 96000 ||
            count != rate / 100 || count > mono_.size() || !samples) {
            reset();
            return;
        }
        if (!voice_ || rate_ != rate || position_ != position) {
            rate_ = rate;
            position_ = position;
            voice_.emplace(rate);
            voice_->setPosition(position < 0 ? -45.f : 45.f, 1.f);
        }
        for (std::size_t i = 0; i < count; ++i)
            mono_[i] = std::int16_t((int(samples[2 * i]) + int(samples[2 * i + 1])) / 2);
        voice_->process(mono_.data(), samples, count);
    }

private:
    unsigned rate_ = 0;
    int position_ = 0;
    std::array<std::int16_t, 960> mono_{};
    std::optional<BinauralVoice> voice_;
};

} // namespace neo::audio