// Standalone resource builder. No icon decoder or build tool ships in the browser.
#define NOMINMAX
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <objidl.h>
#include <wrl/client.h>
#include <cstdio>
#include <fstream>
#include <vector>
#include "../native/paint.hpp"

namespace
{
using namespace Gdiplus;
constexpr std::array sizes{16, 20, 24, 32, 40, 48, 64, 80, 96, 128, 256};
struct Entry
{
    BYTE width, height, palette, reserved;
    WORD planes, bits;
    DWORD length, offset;
};
static_assert(sizeof(Entry) == 16);

bool render(int side, const CLSID &encoder, std::vector<BYTE> &png)
{
    Bitmap image(side, side, PixelFormat32bppARGB);
    {
        Graphics g(&image);
        if (g.Clear(Color(0, 0, 0, 0)) != Ok || g.SetSmoothingMode(SmoothingModeAntiAlias) != Ok ||
            g.SetPixelOffsetMode(PixelOffsetModeHalf) != Ok)
            return false;
        const float s = static_cast<float>(side) / 62.0f;
        art::drawLogo(g, side * .5f - s, side * .5f - .5f * s, s);
        if (g.GetLastStatus() != Ok)
            return false;
    }
    Color corner;
    if (image.GetPixel(0, 0, &corner) != Ok || corner.GetA() != 0)
        return false;
    Microsoft::WRL::ComPtr<IStream> stream;
    STATSTG stat{};
    if (FAILED(CreateStreamOnHGlobal(nullptr, TRUE, &stream)) ||
        image.Save(stream.Get(), &encoder, nullptr) != Ok || FAILED(stream->Stat(&stat, STATFLAG_NONAME)) ||
        !stat.cbSize.QuadPart || stat.cbSize.QuadPart > 1024 * 1024 ||
        FAILED(stream->Seek({}, STREAM_SEEK_SET, nullptr)))
        return false;
    png.resize(stat.cbSize.LowPart);
    ULONG read{};
    return stream->Read(png.data(), stat.cbSize.LowPart, &read) == S_OK && read == stat.cbSize.LowPart;
}

bool generate(const wchar_t *path)
{
    UINT count{}, bytes{};
    if (GetImageEncodersSize(&count, &bytes) != Ok || !bytes)
        return false;
    std::vector<BYTE> data(bytes);
    auto *codecs = reinterpret_cast<ImageCodecInfo *>(data.data());
    if (GetImageEncoders(count, bytes, codecs) != Ok)
        return false;
    const auto *png =
        std::find_if(codecs, codecs + count, [](const auto &c) { return c.FormatID == ImageFormatPNG; });
    if (png == codecs + count)
        return false;
    constexpr WORD header[]{0, 1, static_cast<WORD>(sizes.size())};
    std::array<Entry, sizes.size()> entries{};
    std::array<std::vector<BYTE>, sizes.size()> images;
    DWORD offset = sizeof(header) + sizeof(entries);
    for (size_t i = 0; i < sizes.size(); ++i)
    {
        if (!render(sizes[i], png->Clsid, images[i]))
            return false;
        const BYTE dim = static_cast<BYTE>(sizes[i] == 256 ? 0 : sizes[i]);
        const DWORD length = static_cast<DWORD>(images[i].size());
        entries[i] = {dim, dim, 0, 0, 1, 32, length, offset};
        offset += length;
    }
    std::ofstream out(path, std::ios::binary);
    out.write(reinterpret_cast<const char *>(header), sizeof(header));
    out.write(reinterpret_cast<const char *>(entries.data()), sizeof(entries));
    for (const auto &image : images)
        out.write(reinterpret_cast<const char *>(image.data()), static_cast<std::streamsize>(image.size()));
    out.close();
    return out.good();
}
} // namespace

int wmain(int argc, wchar_t **argv)
{
    if (argc != 2)
        return 2;
    Gdiplus::GdiplusStartupInput options;
    ULONG_PTR token{};
    if (Gdiplus::GdiplusStartup(&token, &options, nullptr) != Gdiplus::Ok)
        return 3;
    const bool saved = generate(argv[1]);
    Gdiplus::GdiplusShutdown(token);
    if (!saved)
        std::fputs("Falha ao criar o icone.\n", stderr);
    return saved ? 0 : 4;
}
