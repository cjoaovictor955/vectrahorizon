// UI thread only. One bounded raster for the start page, shared across its
// invalidated bands. Never retain a decoder or keep the user's file open.
namespace custom
{
struct Image
{
    std::wstring path;
    UINT width{}, height{};
    std::vector<art::C> pixels;
};
Image wallpaper;

bool local(const wchar_t *name)
{
    if (!name || !name[0] || name[1] != L':' || name[2] != L'\\' || wcschr(name + 2, L':'))
        return false;
    wchar_t drive[]{name[0], L':', L'\\', 0};
    return GetDriveTypeW(drive) == DRIVE_FIXED;
}
bool decode(const std::wstring &path, Image &out)
{
    using Microsoft::WRL::ComPtr;
    if (!local(path.c_str()))
        return false;
    HANDLE file = CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING,
                              FILE_FLAG_SEQUENTIAL_SCAN, nullptr);
    if (file == INVALID_HANDLE_VALUE)
        return false;
    struct Guard
    {
        HANDLE handle;
        ~Guard()
        {
            CloseHandle(handle);
        }
    } guard{file};
    LARGE_INTEGER size{};
    wchar_t finalPath[1100]{};
    const auto count = GetFinalPathNameByHandleW(file, finalPath, DWORD(std::size(finalPath)), 0);
    if (count <= 4 || count >= std::size(finalPath) || !local(finalPath + 4) || !GetFileSizeEx(file, &size) ||
        size.QuadPart < 8 || size.QuadPart > (16 << 20))
        return false;
    ComPtr<IWICImagingFactory> factory;
    ComPtr<IWICBitmapDecoder> decoder;
    ComPtr<IWICBitmapFrameDecode> frame;
    GUID type{};
    UINT w{}, h{};
    if (FAILED(CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER,
                                IID_PPV_ARGS(&factory))) ||
        FAILED(factory->CreateDecoderFromFileHandle(reinterpret_cast<ULONG_PTR>(file), nullptr,
                                                    WICDecodeMetadataCacheOnDemand, &decoder)) ||
        FAILED(decoder->GetContainerFormat(&type)) ||
        (type != GUID_ContainerFormatPng && type != GUID_ContainerFormatJpeg) ||
        FAILED(decoder->GetFrame(0, &frame)) || FAILED(frame->GetSize(&w, &h)) || !w || !h || w > 8192 ||
        h > 8192 || w * h > 20000000)
        return false;
    const double ratio = std::min(1., 1920. / std::max(w, h));
    out.width = std::max(1u, UINT(std::round(w * ratio)));
    out.height = std::max(1u, UINT(std::round(h * ratio)));
    ComPtr<IWICBitmapScaler> scaler;
    IWICBitmapSource *source = frame.Get();
    if (ratio < 1)
    {
        if (FAILED(factory->CreateBitmapScaler(&scaler)) ||
            FAILED(scaler->Initialize(source, out.width, out.height, WICBitmapInterpolationModeFant)))
            return false;
        source = scaler.Get();
    }
    ComPtr<IWICFormatConverter> converter;
    if (FAILED(factory->CreateFormatConverter(&converter)) ||
        FAILED(converter->Initialize(source, GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, nullptr,
                                     0, WICBitmapPaletteTypeCustom)))
        return false;
    out.pixels.resize(size_t(out.width) * out.height);
    return SUCCEEDED(converter->CopyPixels(nullptr, out.width * 4, UINT(out.pixels.size() * 4),
                                           reinterpret_cast<BYTE *>(out.pixels.data())));
}
bool ensureImage(const std::wstring &path)
{
    if (wallpaper.path != path)
    {
        Image next{path};
        if (!decode(path, next))
            next.pixels.clear();
        wallpaper = std::move(next);
    }
    return !wallpaper.pixels.empty();
}
void updateImage(bool home)
{
    if (!home || current.backdrop != 3)
    {
        if (!wallpaper.path.empty())
            wallpaper = {};
    }
    else
    {
        try
        {
            ensureImage(current.image);
        }
        catch (const std::bad_alloc &)
        {
            // Keep the built-in background available even under memory pressure.
            wallpaper = {};
        }
    }
}

bool background(const art::Horizon &a)
{
    if (!current.backdrop || (current.backdrop == 3 && wallpaper.pixels.empty()))
        return false;
    const auto bg = base(current.theme);
    const auto tint = highlight(current.accent);
    if (current.backdrop != 3)
    {
        for (int y = a.top; y < a.bottom; ++y)
        {
            auto color = bg;
            if (current.backdrop == 2)
                color = art::Horizon::mix(bg, tint, .35f * float(y) / float(a.height));
            std::fill_n(a.row(y), a.stride(), color);
        }
        return true;
    }
    // Crop to cover. Keep coordinates relative to the whole window, even
    // when only a small region under a hovered button needs repainting.
    const auto &pic = wallpaper;
    const double ratio = std::min(double(pic.width) / a.width, double(pic.height) / a.height);
    const double x0 = (pic.width - a.width * ratio) * .5, y0 = (pic.height - a.height * ratio) * .5;
    const unsigned shade = unsigned(current.dim * 256 / 100);
    for (int y = a.top; y < a.bottom; ++y)
    {
        auto *row = a.row(y);
        const auto offset = std::min(pic.height - 1, UINT(y0 + y * ratio)) * pic.width;
        for (int x = a.left; x < a.right; ++x)
        {
            const auto color = pic.pixels[offset + std::min(pic.width - 1, UINT(x0 + x * ratio))];
            row[x - a.left] = art::Horizon::blend(color, bg, shade);
        }
    }
    return true;
}
void caption()
{
    const auto color = base(current.theme);
    COLORREF rgb = RGB(color >> 16, color >> 8, color);
    DwmSetWindowAttribute(ui.root, DWMWA_CAPTION_COLOR, &rgb, sizeof(rgb));
}
// A single versioned value so a failed write never leaves a partial theme.
// Development binaries never access the user's settings.
struct Stored
{
    DWORD revision{1};
    int theme, accent, width, lines, motion, scale, backdrop, dim, radius, close, icons, clock;
    wchar_t image[1024];
    std::array<int, 4> tiles;
};
constexpr wchar_t key[] = L"Software\\VectraHorizon";
Stored pack(const Style &s)
{
    Stored data{1,     s.theme,  s.accent, s.width, s.lines, s.motion, s.scale, s.backdrop,
                s.dim, s.radius, s.close,  s.icons, s.clock, {},       s.tiles};
    if (s.backdrop == 3)
        std::copy(s.image.begin(), s.image.end(), data.image);
    return data;
}
bool unpack(const Stored &data, Style &result)
{
    if (data.revision != 1 || data.image[std::size(data.image) - 1])
        return false;
    Style s{data.theme, data.accent, data.width, data.lines, data.motion, data.scale, data.backdrop,
            data.dim,   data.radius, data.close, data.icons, data.clock,  data.image, data.tiles};
    if (!valid(s) || (s.backdrop == 3 && !local(s.image.c_str())))
        return false;
    result = std::move(s);
    return true;
}
void load() noexcept
{
#ifndef VH_DEV
    Stored data{};
    DWORD bytes = sizeof(data);
    try
    {
        if (RegGetValueW(HKEY_CURRENT_USER, key, L"Style", RRF_RT_REG_BINARY, nullptr, &data, &bytes) ==
                ERROR_SUCCESS &&
            bytes == sizeof(data))
            unpack(data, current);
    }
    catch (...)
    {
        current = {};
    }
#endif
}
bool save()
{
    if (!valid(current))
        return false;
    const Stored data = pack(current);
#ifdef VH_DEV
    Style test;
    return unpack(data, test);
#else
    return RegSetKeyValueW(HKEY_CURRENT_USER, key, L"Style", REG_BINARY, &data, sizeof(data)) ==
           ERROR_SUCCESS;
#endif
}
bool preview(const Style &s)
{
    if (!valid(s))
        return false;
    Style next = s;
    const bool wasEnabled = ui.tabMotion.requested;
    std::swap(current, next);
    if (current.motion != next.motion)
        ui.tabMotion.requested = current.motion > 0;
    ui.stopAccent();
    ui.stopHover();
    ui.refreshMotion();
    caption();
    ui.lastLayout = Shell::Layout::Other;
    if (!ui.layout())
    {
        std::swap(current, next);
        ui.tabMotion.requested = wasEnabled;
        ui.refreshMotion();
        caption();
        vh_action(Activity);
        return false;
    }
    ui.redraw();
    vh_action(Activity);
    return true;
}
bool pick(Style &s)
{
    wchar_t path[1024]{};
    OPENFILENAMEW dlg{};
    dlg.lStructSize = sizeof(dlg);
    dlg.hwndOwner = GetActiveWindow();
    dlg.lpstrFilter = L"Imagens locais (PNG, JPG)\0*.png;*.jpg;*.jpeg\0\0";
    dlg.lpstrFile = path;
    dlg.nMaxFile = DWORD(std::size(path));
    dlg.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_DONTADDTORECENT;
    if (!GetOpenFileNameW(&dlg))
    {
        if (CommDlgExtendedError())
            MessageBoxW(dlg.hwndOwner, L"Não foi possível abrir o seletor.", L"Imagem", MB_ICONWARNING);
        return false;
    }
    Image next{path};
    if (!decode(path, next))
    {
        MessageBoxW(dlg.hwndOwner,
                    L"Escolha um PNG ou JPEG em disco local, até 16 MB, 20 MP e 8192 px por lado.",
                    L"Não foi possível abrir a imagem", MB_ICONWARNING);
        return false;
    }
    s.image = path;
    s.backdrop = 3;
    wallpaper = std::move(next);
    return true;
}
} // namespace custom
