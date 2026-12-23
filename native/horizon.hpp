#pragma once
#include "paint.hpp"
#include <algorithm>
#include <cstddef>
#include <vector>
#if defined(_M_X64) || defined(__SSE2__)
#include <emmintrin.h>
#endif

// All coordinates belong to the full client area, even when the DIB contains
// only a few damaged pixels. No wallpaper, decoder, persistent texture or timer.
namespace art
{
struct Horizon
{
    C *pixels;
    int left, top, right, bottom;
    int width, height;
    bool night;
    int stride() const
    {
        return right - left;
    }
    C *row(int y) const
    {
        return pixels + std::size_t(y - top) * std::size_t(stride());
    }

    static float unit(float x)
    {
        return std::clamp(x, 0.f, 1.f);
    }
    static C mix(C a, C b, float fraction)
    {
        return blend(a, b, static_cast<unsigned>(unit(fraction) * 256));
    }
    static C blend(C a, C b, unsigned f)
    {
        // Two unsigned lanes for red and blue, separated by eight guard bits.
        const auto rb = ((a & 0xff00ff) * (256 - f) + (b & 0xff00ff) * f) >> 8;
        const auto g = ((a & 0x00ff00) * (256 - f) + (b & 0x00ff00) * f) >> 8;
        return 0xff000000 | (rb & 0xff00ff) | (g & 0x00ff00);
    }
    struct Random
    {
        unsigned state;
        float next()
        {
            state = state * 1664525u + 1013904223u;
            return float(state >> 8) / 16777216.f;
        }
    };
    static float noise(float x, unsigned seed)
    {
        auto at = [seed](unsigned i) {
            unsigned z = i * 747796405u + seed;
            z = (z ^ (z >> 16)) * 2246822519u;
            return float(z >> 8) / 16777216.f - .5f;
        };
        const auto x0 = static_cast<unsigned>(x);
        return std::lerp(at(x0), at(x0 + 1), x - float(x0));
    }
    void streak(int x, int y, int length, C color, float alpha) const
    {
        if (length <= 0 || y < top || y >= bottom || x >= right || x + length <= left)
            return;
        auto *r = row(y);
        const int first = std::max(x, left) - left;
        const int end = std::min(x + length, right) - left;
        if (alpha == 1.f)
            std::fill(r + first, r + end, color);
        else
            for (int i = first; i < end; ++i)
                r[i] = mix(r[i], color, alpha);
    }
    void stars(float w, float h) const
    {
        Random rng{657};
        const float scale = std::min(w / 970, h / 610);
        const int count = std::clamp(int(w * h / 7200), 48, 320);
        for (int i = 0; i < count; ++i)
        {
            const float x = rng.next(), y = .065f + rng.next() * .61f;
            const float light = .38f + rng.next() * .60f;
            if (std::abs(x - .5f) < .265f && y > .16f && y < .62f)
                continue;
            const int sx = int(w * x), sy = int(h * y);
            const int n = std::max(1, int(scale * (i % 5 ? .92f : 1.46f)));
            for (int dy = 0; dy < n; ++dy)
                streak(sx, sy + dy, n, 0xffd8eaff, light);
            if (i % 19 == 0)
                for (int j = 1; j < n * 4; ++j)
                {
                    const float a = .54f / float(j);
                    for (int sign : {-1, 1})
                    {
                        streak(sx, sy + j * sign, 1, 0xffa7d5ff, a);
                        streak(sx + j * sign, sy, 1, 0xffa7d5ff, a);
                    }
                }
        }
        const float trail = std::min(w * .11f, h * .18f);
        for (int n = 0; n < int(trail); ++n)
        {
            const float t = 1 - float(n) / trail;
            const int y = int(h * .224f - float(n) * .34f);
            for (int i = 0; i < std::max(1, int(scale)); ++i)
                streak(int(w * .814f) + n, y + i, 1, 0xffc5dfff, t * t * .72f);
        }
    }
    // Interpolate all three channels with the same 8-bit fraction as mix().
    // SSE2 is part of the x64 baseline. No loads or stores beyond the last
    // complete block, even for a one-pixel dirty rectangle.
    static void gradient(C *out, const std::vector<unsigned short> &weights, C base, C center)
    {
        std::size_t i = 0;
#if defined(_M_X64) || defined(__SSE2__)
        // a * 256 + (b - a) * weight fits in 16 unsigned bits. The low
        // half of the multiply also works for negative color differences.
        const auto channel = [base, center](int bits, __m128i factors) {
            const int a = int((base >> bits) & 255), b = int((center >> bits) & 255);
            const auto delta = _mm_mullo_epi16(factors, _mm_set1_epi16(short(b - a)));
            return _mm_srli_epi16(_mm_add_epi16(_mm_set1_epi16(short(a << 8)), delta), 8);
        };
        for (; i + 8 <= weights.size(); i += 8)
        {
            const auto f = _mm_loadu_si128(reinterpret_cast<const __m128i *>(weights.data() + i));
            const auto bg = _mm_or_si128(channel(0, f), _mm_slli_epi16(channel(8, f), 8));
            const auto ra = _mm_or_si128(channel(16, f), _mm_set1_epi16(-256));
            _mm_storeu_si128(reinterpret_cast<__m128i *>(out + i), _mm_unpacklo_epi16(bg, ra));
            _mm_storeu_si128(reinterpret_cast<__m128i *>(out + i + 4), _mm_unpackhi_epi16(bg, ra));
        }
#endif
        for (; i < weights.size(); ++i)
            out[i] = mix(base, center, float(weights[i]) / 256);
    }
    void sky(float w, float h, int lake, float sun, float radius) const
    {
        constexpr C colors[]{0xff090f20, 0xff0c1833, 0xff122958, 0xff1f407f, 0xff4565b9,
                             0xff716ace, 0xffa478d5, 0xffc58bdf, 0xffe1aeeb};
        constexpr float stops[]{0, .245f, .46f, .625f, .74f, .835f, .91f, .965f, 1};
        int stop = 1;
        Random waves{781};
        const float sunY = float(lake) - radius * 1.84f;
        // Horizontal weights only change at the waterline.
        std::vector<unsigned short> weights;
        for (int y = top; y < bottom; ++y)
        {
            const float line = float(y), water = (line - float(lake)) / (h - float(lake));
            const float t = unit(line / float(lake));
            while (t > stops[stop])
                ++stop;
            C base =
                mix(colors[stop - 1], colors[stop], (t - stops[stop - 1]) / (stops[stop] - stops[stop - 1]));
            const float glow = unit((t - .605f) * 2.55f);
            C center = mix(base, 0xffffbcae, glow * glow);
            if (night)
            {
                base = mix(base, 0xff251841, .48f);
                center = mix(base, 0xffb0afff, glow * glow);
            }
            // Modulate the existing horizontal gradient once per row. The
            // glow needs no second pass or additional per-pixel arithmetic.
            const float dy = line - sunY;
            const float light = unit(1 - dy * dy / (radius * radius * 4));
            if (light > 0)
                center = mix(center, night ? 0xffbecaff : 0xffffdbbe, light * light * .45f);
            if (water >= 0)
            {
                base = mix(0xff425aa1, 0xff080f23, unit(.12f + water * 1.07f));
                center = mix(night ? 0xffa3a4f6 : 0xfff6adc6, 0xff080f23, unit(.09f + water * 1.18f));
            }
            C *out = row(y);
            if (center == base)
                std::fill_n(out, stride(), base);
            else
            {
                if (weights.empty() || y == lake)
                {
                    weights.resize(stride());
                    const float spread = 1.f / (w * (water >= 0 ? .36f : .32f));
                    for (int x = left; x < right; ++x)
                    {
                        const float d = (float(x) - sun) * spread;
                        const float k = unit(1 - d * d);
                        weights[x - left] = static_cast<unsigned short>(k * k * k * 256);
                    }
                }
                gradient(out, weights, base, center);
            }
            if (std::abs(dy) < radius)
            {
                const float half = std::sqrt(radius * radius - dy * dy);
                const int start = int(sun - half);
                int end = int(sun + half);
                if (night)
                {
                    const float shifted = dy + radius * .31f;
                    if (std::abs(shifted) < radius)
                        end = std::min(
                            end, int(sun + radius * .49f - std::sqrt(radius * radius - shifted * shifted)));
                }
                if (end > start)
                    streak(start, y, end - start,
                           night ? 0xffefefff : mix(0xfffffdf6, 0xffffe2da, (dy / radius + 1) / 2), 1);
            }
            if (water >= 0 && water < .74f)
            {
                // Derive the wave phase from the physical row, independent of clipping.
                waves.state = unsigned(y) * 374761393u;
                const float span = radius * (1.1f + 1.1f * water);
                const int length = int((.14f + waves.next() * 1.25f) * span);
                streak(int(sun + (waves.next() - .5f) * span) - length / 2, y, length,
                       night ? 0xffeceaff : 0xffffe0b0, (.78f - water) * waves.next());
            }
        }
        stars(w, h);
    }
    void draw() const
    {
        if (width <= 0 || height < 2)
        {
            for (int y = top; y < bottom; ++y)
                std::fill_n(row(y), stride(), bar);
            return;
        }
        const float w = float(width), h = float(height);
        const int lake = int(h * .785f);
        const float rise = std::min(w * .204f, h * .26f);
        // Leave space for the privacy button even at the minimum width.
        constexpr float orbit = .735f;
        const float sun = w * orbit, radius = std::min(w * .034f, h * .049f);
        sky(w, h, lake, sun, radius);
        if (bottom <= lake - rise * 1.25f)
            return;
        // The distant peaks, light-facing ridges and the dark shoreline use
        // the same height field in the reflection as above the water.
        constexpr float peaks[][21] = {{.65f, .46f, .62f, .58f, .63f, .48f, .56f, .38f, .46f, .52f, .33f,
                                        .25f, .38f, .2f,  .09f, .07f, .19f, .46f, .49f, .59f, .45f},
                                       {.68f, .76f, .66f, 1,    .79f, .58f, .42f, .51f, .32f, .28f, .16f,
                                        .25f, .13f, .09f, .02f, .03f, .06f, .22f, .41f, .77f, .56f},
                                       {.72f, .54f, .39f, .22f, .29f, .31f, .25f, .16f, .12f, .06f, .03f,
                                        .08f, .04f, .01f, 0,    0,    .01f, .06f, .13f, .33f, .39f},
                                       {.50f,  .42f,  .33f,  .25f,  .18f,  .16f,  .08f,
                                        .04f,  -.03f, -.12f, -.15f, -.17f, -.16f, -.15f,
                                        -.12f, -.05f, .01f,  .08f,  .17f,  .29f,  .35f}};
        constexpr C shade[]{0xff645eb2, 0xff263f83, 0xff122956, 0xff0c1a39};
        constexpr C foot[]{0xffb092db, 0xff8271d1, 0xff425795, 0xff1c3264};
        // Fog reaches zero above this row. Quantize its weight once per
        // scanline, exactly as mix() does for an individual pixel.
        const int fogDepth = std::min(lake - top, int(rise / 1.95f) + 1);
        struct Mist
        {
            unsigned weight;
            std::array<C, 4> color;
        };
        std::vector<Mist> mist(std::max(0, fogDepth));
        for (int dy = 1; dy <= fogDepth; ++dy)
        {
            const float fog = unit(1 - float(dy) / rise * 1.95f);
            auto &m = mist[dy - 1];
            m.weight = static_cast<unsigned>(fog * fog * .71f * 256);
            for (int i = 0; i < 4; ++i)
                m.color[i] = blend(shade[i], foot[i], m.weight);
        }
        // Skip peaks below the clip. The four noise scales add at most .0845
        // and the two nearest layers add at most .006 + orbit * .042.
        const float minAltitude = float(lake - bottom) / rise - .13f;
        // Even the highest ridge reflects less than (1.13 * .31 + .012)
        // times the rise below the waterline. Deeper slices need only shore.
        const int firstLayer = top < lake + rise * .4f ? 3 : -1;
        for (int x = left; x < right; ++x)
        {
            const float f = float(x) / w, slope = f * 20.f;
            const int i = std::min(19, int(slope));
            const float at = slope - float(i);
            const float distance = std::abs(f - orbit);
            int last = lake;
            for (int layer = firstLayer; layer >= 0; --layer)
            {
                const auto &p = peaks[layer];
                const float peak = std::lerp(p[i], p[i + 1], at);
                if (peak < minAltitude)
                    continue;
                const auto seed = unsigned(layer) * 8251u;
                const float broken = noise(f * 74, seed) * .105f + noise(f * 217, seed) * .042f +
                                     noise(f * 539, seed) * .015f + noise(f * 1180, seed) * .007f;
                const float altitude = peak + broken * unit(distance * 5);
                int ridge = lake - int(altitude * rise);
                if (layer == 3 && altitude < 0)
                    continue;
                if (layer >= 2)
                    ridge -= int(unit(noise(f * 970, seed) + .31f) * rise * (.006f + distance * .042f));
                if (ridge >= last || ridge >= bottom)
                    continue;
                if (last <= top)
                {
                    last = ridge;
                    continue;
                }
                const float light = unit(.44f + (f < orbit ? 1 : -1) * (p[i] - p[i + 1]) * 1.45f +
                                         noise(f * 90, seed) * .85f);
                const float snow = layer == 1 ? unit((altitude - .49f) * 1.65f) : 0;
                const float vein = noise(f * 98, seed) + .52f * noise(f * 241, seed);
                const auto rock = shade[layer];
                const auto tint = mix(rock, night ? 0xffb5acf7 : 0xfffdc4bb,
                                      unit(.94f - distance * 4.7f) * (layer < 2 ? .76f : .25f));
                const auto ice = mix(tint, mix(0xff80beff, 0xffecd9ff, light * light), .39f + light * .55f);
                const auto ledge = mix(tint, 0xff9a91e9, light * .39f);
                const int edge = ridge + int(rise * snow * unit(.064f + vein * .33f + light * .13f));
                const int shelf = edge + int(rise * snow * unit(.2f + broken * 1.7f - vein * .5f));
                const int end = std::min(bottom, last);
                int y = std::max(top, ridge);
                for (; y < std::min(end, edge); ++y)
                    row(y)[x - left] = ice;
                for (; y < end; ++y)
                {
                    const int dy = lake - y;
                    const C color = y < shelf ? ledge : tint;
                    if (dy > fogDepth)
                        row(y)[x - left] = color;
                    else
                    {
                        const auto &m = mist[dy - 1];
                        row(y)[x - left] =
                            color == rock ? m.color[layer] : blend(color, foot[layer], m.weight);
                    }
                }
                last = ridge;
            }
            const int reflection = lake + int(float(lake - last) * .31f + noise(f * 619, 231) * rise * .024f);
            for (int y = std::max(top, lake); y < std::min(bottom, reflection); ++y)
            {
                auto &pixel = row(y)[x - left];
                pixel = mix(pixel, 0xff131f4a, .48f);
            }
            const float shore = unit((std::abs(f - .53f) - .24f) * 3.55f);
            const int edge = int(h * (1 - .25f * shore * shore - .015f * noise(f * 50, 484)));
            for (int y = std::max(edge, top); y < bottom; ++y)
                row(y)[x - left] = 0xff080f23;
        }
        Random rng{534};
        for (int i = 0; i < 280; ++i)
        {
            const float depth = rng.next() * .67f;
            const float x = .18f + rng.next() * .67f;
            const float widthFraction = .001f + rng.next() * .023f * (depth + .36f);
            streak(int(x * w), lake + int(depth * (h - float(lake))), int(w * widthFraction),
                   i % 3 ? 0xff181a48 : 0xffd4b6f0, .4f * (1 - depth));
        }
        // Foreground firs cast a crisp silhouette against the reflected sky.
        for (int i = 0; i < 244; ++i)
        {
            const float t = rng.next(), size = rng.next();
            const float x = (i % 2 ? .245f * t : 1 - .207f * t);
            const float coast = unit((std::abs(x - .53f) - .24f) * 3.55f);
            const int base = int(h * (1.047f - .25f * coast * coast));
            const int tree = int(rise * (.1f + size * size * .76f) * coast);
            const int cx = int(x * w);
            if (base <= top || base - tree >= bottom || cx + tree / 5 < left || cx - tree / 5 >= right)
                continue;
            Random branches{unsigned(i)};
            for (int j = 0; j < tree; ++j)
            {
                const float k = float(j) / float(tree);
                const float tier = std::fmod(k * 9, 1.f);
                const int dx = int(float(j) * (.052f + .036f * tier + branches.next() * .049f));
                streak(cx - dx, base - tree + j, 2 * dx + 1, 0xff080f23, 1);
            }
        }
    }
};
} // namespace art
