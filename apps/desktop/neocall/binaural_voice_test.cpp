#include "binaural_voice.h"

#include <cmath>
#include <cstdlib>
#include <iostream>
#include <limits>
#include <vector>

using neo::audio::BinauralVoice;

void check(bool pass, const char *description) {
    if (!pass) {
        std::cerr << "FAIL: " << description << '\n';
        std::exit(1);
    }
    std::cout << "PASS: " << description << '\n';
}

struct Audio {
    std::vector<std::int16_t> mono, stereo;
    explicit Audio(std::size_t frames = 4800) : mono(frames), stereo(2 * frames) {}
    void render(BinauralVoice &renderer) { renderer.process(mono.data(), stereo.data(), mono.size()); }
    double energy(std::size_t channel, std::size_t skip = 0) const {
        double e = 0;
        for (std::size_t i = skip; i < mono.size(); ++i) {
            double sample = stereo[2 * i + channel];
            e += sample * sample;
        }
        return e;
    }
    std::size_t onset(std::size_t channel) const {
        for (std::size_t i = 0; i < mono.size(); ++i)
            if (stereo[2 * i + channel] != 0) return i;
        return mono.size();
    }
};

Audio impulse(unsigned rate, float azimuth, float range = 1.f) {
    BinauralVoice renderer(rate);
    Audio audio;
    renderer.setPosition(azimuth, range);
    audio.render(renderer); // let the spatial position ramp complete in silence
    audio.mono[100] = 16000;
    audio.render(renderer);
    return audio;
}

double toneRatio(double hz) {
    BinauralVoice renderer(48000);
    renderer.setPosition(90.f, 1.f);
    Audio audio;
    for (std::size_t i = 0; i < audio.mono.size(); ++i)
        audio.mono[i] = static_cast<std::int16_t>(10000 * std::sin(6.283185307179586 * hz * double(i) / 48000));
    audio.render(renderer);
    return audio.energy(0, 3600) / audio.energy(1, 3600);
}

int main() {
    const auto centre = impulse(48000, 0);
    check(centre.onset(0) == 100 && centre.onset(1) == 100 &&
          centre.stereo[200] == 16000 && centre.stereo[201] == 16000, "centred PCM is unchanged and sits equally in both ears");
    for (unsigned rate : {8000u, 16000u, 48000u, 96000u}) {
        const auto right = impulse(rate, 90);
        const auto left = impulse(rate, -90);
        const auto delay = std::size_t(float(rate) * 0.00065f);
        check(right.onset(1) == 100 && right.onset(0) == 100 + delay &&
              left.onset(0) == 100 && left.onset(1) == 100 + delay &&
              right.energy(0) < right.energy(1) && left.energy(1) < left.energy(0),
              "interaural delay and head shadow are symmetric at this sample rate");
    }
    check(toneRatio(150) > 0.9 && toneRatio(6000) < 0.15,
          "head shadow attenuates treble more than bass; not plain stereo balance");
    const auto far = impulse(48000, 0, 2);
    check(std::abs(far.stereo[200] - 8000) <= 1, "doubling distance halves amplitude");
    const auto invalid = impulse(48000, std::numeric_limits<float>::quiet_NaN(), std::numeric_limits<float>::infinity());
    check(invalid.stereo == centre.stereo, "nonfinite controls fall back to centred near voice");
    BinauralVoice whole(48000), split(48000);
    whole.setPosition(70, 2);
    split.setPosition(70, 2);
    Audio data;
    for (std::size_t i = 0; i < data.mono.size(); ++i)
        data.mono[i] = i % 2 ? std::int16_t(-32768) : std::int16_t(32767);
    data.render(whole);
    std::vector<std::int16_t> pieces(data.stereo.size());
    split.process(data.mono.data(), pieces.data(), 967);
    split.process(data.mono.data() + 967, pieces.data() + 1934, data.mono.size() - 967);
    check(pieces == data.stereo, "state and smoothing are invariant across callback boundaries");
    neo::audio::CallBinauralRenderer playout;
    std::vector<std::int16_t> fixture(960), pcm;
    fixture[200] = fixture[201] = 16000;
    pcm = fixture;
    playout.render(0, 2, 48000, 480, pcm.data());
    check(pcm == fixture, "ordinary stereo frame is bit-identical");
    pcm.resize(480);
    const auto monoOnly = pcm;
    playout.render(1, 1, 48000, 480, pcm.data());
    check(pcm == monoOnly, "mono fallback is bit-identical and does not overrun its buffer");
    pcm = fixture;
    playout.render(1, 2, 32000, 480, pcm.data());
    check(pcm == fixture, "inconsistent frame length is bypassed");
    for (int position : {-1, 1}) {
        for (int block = 0; block < 20; ++block) {
            pcm.assign(960, 0);
            playout.render(position, 2, 48000, 480, pcm.data());
        }
        pcm = fixture;
        playout.render(position, 2, 48000, 480, pcm.data());
        const int nearEar = position < 0 ? 0 : 1;
        check(pcm[200 + nearEar] == 16000 && pcm[201 - nearEar] == 0,
              "call render puts the requested near-ear signal first");
    }
    pcm.assign(960, 0);
    pcm[958] = pcm[959] = 16000;
    playout.render(1, 2, 48000, 480, pcm.data());
    playout.reset();
    pcm.assign(960, 0);
    playout.render(1, 2, 48000, 480, pcm.data());
    check(std::all_of(pcm.begin(), pcm.end(), [](auto sample) { return sample == 0; }),
          "new call cannot play samples from previous call history");
    return 0;
}