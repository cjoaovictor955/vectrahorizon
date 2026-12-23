// Offline MSI artwork. Reuse the browser's renderer without shipping a runtime.
#define NOMINMAX
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <objidl.h>
#include <array>
#include <cfloat>
#include <cmath>
#include <fstream>
#include <unordered_map>
#include "../native/horizon.hpp"

namespace
{
// The MSI stores artwork uncompressed. Weight the distance by colour frequency
// so the sky gets fine gradients while small highlights retain their hue.
using Palette = std::array<DWORD, 256>;

Palette indexColors(const std::vector<art::C> &pixels, std::vector<BYTE> &indices)
{
    Palette palette{};
    std::unordered_map<DWORD, unsigned> frequency;
    for (const auto pixel : pixels)
        ++frequency[pixel];
    std::vector<double> weight;
    weight.reserve(pixels.size());
    for (const auto pixel : pixels)
        weight.push_back(std::sqrt(frequency.at(pixel)));
    std::vector<double> distance(pixels.size(), DBL_MAX);
    size_t next = 0;
    for (size_t i = 0; i < palette.size(); ++i) {
        const DWORD color = pixels[next] & 0xffffff;
        palette[i] = color;
        for (size_t j = 0; j < pixels.size(); ++j) {
            const auto pixel = pixels[j];
            const int r = GetRValue(pixel) - GetRValue(color);
            const int g = GetGValue(pixel) - GetGValue(color);
            const int b = GetBValue(pixel) - GetBValue(color);
            const double error = (r * r + g * g + b * b) * weight[j];
            if (error < distance[j]) {
                distance[j] = error;
                indices[j] = static_cast<BYTE>(i);
            }
        }
        const auto worst = std::max_element(distance.begin(), distance.end());
        if (*worst == 0)
            break;
        next = static_cast<size_t>(worst - distance.begin());
    }
    return palette;
}

bool generate(const wchar_t *path)
{
    constexpr int w = 624, h = 132;
    std::vector<art::C> pixels(w * h);
    art::Horizon{pixels.data(), 0, 0, w, h, w, h, true}.draw();
    for (int y = 0; y < h; ++y)
        for (int x = 0; x < w / 2; ++x)
            pixels[y * w + x] = art::Horizon::mix(0xff09152e, pixels[y * w + x], 2.f * x / w);
    {
        Gdiplus::Bitmap bitmap(w, h, w * 4, PixelFormat32bppARGB, reinterpret_cast<BYTE *>(pixels.data()));
        if (bitmap.GetLastStatus() != Gdiplus::Ok)
            return false;
        Gdiplus::Graphics g(&bitmap);
        if (g.SetSmoothingMode(Gdiplus::SmoothingModeAntiAlias) != Gdiplus::Ok)
            return false;
        art::drawLogo(g, 60, 65, 1.14f);
        if (g.GetLastStatus() != Gdiplus::Ok)
            return false;
    }

    std::vector<BYTE> indices(pixels.size());
    const auto palette = indexColors(pixels, indices);
    constexpr DWORD offset = sizeof(BITMAPFILEHEADER) + sizeof(BITMAPINFOHEADER) + sizeof(Palette);
    constexpr DWORD bytes = w * h;
    static_assert(w % 4 == 0);
    constexpr BITMAPFILEHEADER file{0x4d42, offset + bytes, 0, 0, offset};
    constexpr BITMAPINFOHEADER info{sizeof(BITMAPINFOHEADER), w, h, 1, 8, BI_RGB, bytes, 0, 0, 256, 0};
    std::ofstream out(path, std::ios::binary);
    out.write(reinterpret_cast<const char *>(&file), sizeof(file));
    out.write(reinterpret_cast<const char *>(&info), sizeof(info));
    out.write(reinterpret_cast<const char *>(palette.data()), sizeof(palette));
    for (int y = h - 1; y >= 0; --y)
        out.write(reinterpret_cast<const char *>(&indices[y * w]), w);
    out.close();
    return out.good();
}
} // namespace

int wmain(int argc, wchar_t **argv)
{
    if (argc != 2 || GetFileAttributesW(argv[1]) != INVALID_FILE_ATTRIBUTES)
        return 2;
    Gdiplus::GdiplusStartupInput options;
    ULONG_PTR token{};
    if (Gdiplus::GdiplusStartup(&token, &options, nullptr) != Gdiplus::Ok)
        return 3;
    const bool saved = generate(argv[1]);
    Gdiplus::GdiplusShutdown(token);
    return saved ? 0 : 4;
}
