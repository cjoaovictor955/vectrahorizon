#pragma once
#include <gdiplus.h>
#include <algorithm>
#include <cmath>
#include <array>
#include <optional>
#include <string>

// Coordinates are device independent. Painting is only requested on invalidation.
namespace art
{
using namespace Gdiplus;
using C = unsigned long;
constexpr C white = 0xfff5f7ff, muted = 0xffaebdd7, blue = 0xff95c5ff;
constexpr C field = 0xff151f36, bar = 0xff0a1020;
constexpr COLORREF fieldBrush = RGB((field >> 16) & 255, (field >> 8) & 255, field & 255);

struct PaintSession
{
    HWND window;
    PAINTSTRUCT ps{};
    HDC dc;
    explicit PaintSession(HWND win) noexcept : window(win), dc(BeginPaint(win, &ps))
    {
    }
    ~PaintSession()
    {
        EndPaint(window, &ps);
    }
    PaintSession(const PaintSession &) = delete;
    PaintSession &operator=(const PaintSession &) = delete;
};

// One frame per invalidation. A top-down DIB avoids costly GDI+ conversion
// for a full article. The ordinary toolbar needs just a small compatible bitmap.
struct FrameBuffer
{
    HDC dc{};
    HBITMAP bitmap{};
    HGDIOBJ old{};
    void *pixels{};

    FrameBuffer(HDC source, int width, int height, bool dib) noexcept : dc(CreateCompatibleDC(source))
    {
        if (!dc || width <= 0 || height <= 0)
            return;
        if (dib)
        {
            BITMAPINFO spec{};
            auto &b = spec.bmiHeader;
            b.biSize = sizeof(b);
            b.biWidth = width;
            b.biHeight = -height;
            b.biPlanes = 1;
            b.biBitCount = 32;
            bitmap = CreateDIBSection(dc, &spec, DIB_RGB_COLORS, &pixels, nullptr, 0);
            if (!pixels)
                return;
        }
        else
            bitmap = CreateCompatibleBitmap(source, width, height);
        if (bitmap)
        {
            old = SelectObject(dc, bitmap);
            if (old == HGDI_ERROR)
                old = nullptr;
        }
    }
    explicit operator bool() const noexcept
    {
        return old != nullptr;
    }
    ~FrameBuffer()
    {
        if (old)
            SelectObject(dc, old);
        if (dc)
            DeleteDC(dc);
        if (bitmap)
            DeleteObject(bitmap);
    }
    FrameBuffer(const FrameBuffer &) = delete;
    FrameBuffer &operator=(const FrameBuffer &) = delete;
};

// Resolving a font family on each DrawString dominated the cost of a tab
// strip. Fonts use logical pixels and the same transform as their glyphs.
// Only the UI thread calls this cache. There are no page-provided font names.
struct Fonts
{
    struct Entry
    {
        std::wstring face;
        float size{};
        bool bold{};
        std::optional<Font> font;
    };
    std::array<Entry, 24> entries;
    size_t next{};
    Font *get(const wchar_t *face, float size, bool bold)
    {
        for (auto &e : entries)
            if (e.font && e.size == size && e.bold == bold && e.face == face)
                return &*e.font;
        auto &e = entries[next++ % entries.size()];
        e.face = face;
        e.size = size;
        e.bold = bold;
        return &e.font.emplace(face, size, bold ? FontStyleBold : FontStyleRegular, UnitPixel);
    }
    void release() noexcept
    {
        for (auto &e : entries)
            e.font.reset();
    }
};
inline Fonts fonts;

// One silhouette for the title bar, start page and Windows icon resource.
inline void drawLogo(Graphics &g, float x, float y, float s)
{
    const std::array<PointF, 6> left{
        PointF{x - 28 * s, y - 19 * s}, {x - 16 * s, y - 19 * s}, {x, y + 8 * s},
        {x + 4 * s, y + 15 * s},        {x, y + 23 * s},          {x - 3 * s, y + 23 * s}};
    const std::array<PointF, 4> right{PointF{x - 3 * s, y + 23 * s},
                                      {x + 9 * s, y - 4 * s},
                                      {x + 30 * s, y - 22 * s},
                                      {x + 3 * s, y + 23 * s}};
    LinearGradientBrush a(PointF{x - 24 * s, y - 20 * s}, PointF{x, y + 21 * s}, Color(0xff89f5ff),
                          Color(0xff477fff));
    LinearGradientBrush b(PointF{x, y + 21 * s}, PointF{x + 30 * s, y - 22 * s}, Color(0xff578dff),
                          Color(0xffc29bff));
    g.FillPolygon(&a, left.data(), 6);
    g.FillPolygon(&b, right.data(), 4);
    Pen stroke(Color(0xffbbdbff), 3 * s);
    stroke.SetLineCap(LineCapRound, LineCapRound, DashCapRound);
    g.DrawLine(&stroke, x - 5 * s, y - 8 * s, x + 11 * s, y - 15 * s);
}

struct Canvas
{
    Graphics g;
    RectF clip{};
    // GDI+ creates a native resource for every Pen. Reuse consecutive
    // strokes on this canvas, never across paints or device contexts.
    std::optional<Pen> stroke;
    C strokeColor{};
    float strokeWidth{};
    explicit Canvas(HDC dc, float scale, int left = 0, int top = 0) : g(dc)
    {
        g.TranslateTransform(-float(left), -float(top));
        g.ScaleTransform(scale, scale);
        g.GetVisibleClipBounds(&clip);
        g.SetSmoothingMode(SmoothingModeAntiAlias);
        g.SetTextRenderingHint(TextRenderingHintClearTypeGridFit);
    }
    bool visible(float x, float y, float w, float h) const
    {
        return x + w >= clip.X - 2 && y + h >= clip.Y - 2 && x <= clip.GetRight() + 2 &&
               y <= clip.GetBottom() + 2;
    }
    void line(float x, float y, float x2, float y2, C color, float width = 1.6f)
    {
        if (!visible(std::min(x, x2) - width, std::min(y, y2) - width, std::abs(x2 - x) + 2 * width,
                     std::abs(y2 - y) + 2 * width))
            return;
        if (!stroke || strokeColor != color || strokeWidth != width)
        {
            strokeColor = color;
            strokeWidth = width;
            stroke.emplace(Color(color), width).SetLineCap(LineCapRound, LineCapRound, DashCapRound);
        }
        g.DrawLine(&*stroke, x, y, x2, y2);
    }
    void dot(float x, float y, float r, C color)
    {
        if (!visible(x - r, y - r, 2 * r, 2 * r))
            return;
        SolidBrush b{Color(color)};
        g.FillEllipse(&b, x - r, y - r, r * 2, r * 2);
    }
    void box(float x, float y, float w, float h, float r, C fill, C border = 0)
    {
        if (w <= 0 || h <= 0 || !visible(x, y, w, h))
            return;
        GraphicsPath p;
        const float d = std::min({r * 2, w, h});
        if (d <= 0)
            p.AddRectangle(RectF{x, y, w, h});
        else
        {
            p.AddArc(x, y, d, d, 180.f, 90.f);
            p.AddArc(x + w - d, y, d, d, 270.f, 90.f);
            p.AddArc(x + w - d, y + h - d, d, d, 0.f, 90.f);
            p.AddArc(x, y + h - d, d, d, 90.f, 90.f);
        }
        p.CloseFigure();
        SolidBrush b{Color(fill)};
        g.FillPath(&b, &p);
        if (border)
        {
            Pen pen{Color(border), 1.f};
            g.DrawPath(&pen, &p);
        }
    }
    void label(const wchar_t *text, float x, float y, float w, float h, float size, C color,
               bool bold = false, bool center = true, const wchar_t *face = L"Segoe UI", bool right = false)
    {
        if (w <= 0 || h <= 0 || !visible(x, y, w, h))
            return;
        const auto *font = fonts.get(face, size, bold);
        StringFormat fmt;
        fmt.SetFormatFlags(StringFormatFlagsNoWrap);
        fmt.SetTrimming(StringTrimmingEllipsisCharacter);
        fmt.SetLineAlignment(StringAlignmentCenter);
        fmt.SetAlignment(right ? StringAlignmentFar : center ? StringAlignmentCenter : StringAlignmentNear);
        SolidBrush b{Color(color)};
        g.DrawString(text, -1, font, RectF(x, y, w, h), &fmt, &b);
    }
    void logo(float x, float y, float s)
    {
        if (!visible(x - 30 * s, y - 24 * s, 60 * s, 48 * s))
            return;
        drawLogo(g, x, y, s);
    }
    void brand(float mid, float y, float size, float progress)
    {
        if (!visible(mid - 5 * size, y - size, 10 * size, 2 * size))
            return;
        const auto *format = StringFormat::GenericTypographic();
        const auto first = [size] { return fonts.get(L"Segoe UI Semibold", size, false); };
        const auto second = [size] { return fonts.get(L"Segoe UI", size, false); };
        RectF a{}, b{};
        g.MeasureString(L"Vectra", -1, first(), PointF{}, format, &a);
        g.MeasureString(L"Horizon", -1, second(), PointF{}, format, &b);
        const float x = mid - (a.Width + b.Width - size * 1.93f) / 2;
        const float top = y - a.Height / 2 - size * .05f;
        logo(x - size * 1.12f, y, size / 36 * std::lerp(.78f, 1.f, progress));
        SolidBrush bright(Color(0xfff7faff)), soft(Color(0xffbfd5ff));
        g.DrawString(L"Vectra", -1, first(), PointF{x, top}, format, &bright);
        g.DrawString(L"Horizon", -1, second(), PointF{x + a.Width + .4f, top}, format, &soft);
    }
    void arrow(float x, float y, float s, C ink)
    {
        line(x - 7 * s, y, x + 7 * s, y, ink, 1.9f);
        line(x + s, y - 6 * s, x + 7 * s, y, ink, 1.9f);
        line(x + s, y + 6 * s, x + 7 * s, y, ink, 1.9f);
    }
    void reload(float x, float y, bool loading, C ink)
    {
        if (!visible(x - 9, y - 9, 18, 18))
            return;
        if (loading)
        {
            line(x - 5, y - 5, x + 5, y + 5, ink, 1.8f);
            line(x + 5, y - 5, x - 5, y + 5, ink, 1.8f);
            return;
        }
        Pen rim{Color(ink), 1.7f};
        rim.SetLineCap(LineCapRound, LineCapRound, DashCapRound);
        g.DrawArc(&rim, x - 6.5f, y - 6.5f, 13.f, 13.f, 18.f, 307.f);
        line(x + 1, y - 3, x + 6, y - 3, ink, 1.7f);
        line(x + 6, y - 8, x + 6, y - 3, ink, 1.7f);
    }
    void speaker(float x, float y, bool silent, bool focused, C ink)
    {
        if (!visible(x - 9, y - 9, 18, 18))
            return;
        const PointF cone[]{{x - 7, y - 2.5f}, {x - 4, y - 2.5f}, {x, y - 6},
                            {x, y + 6},        {x - 4, y + 2.5f}, {x - 7, y + 2.5f}};
        SolidBrush fill{Color(ink)};
        g.FillPolygon(&fill, cone, 6);
        if (silent)
        {
            line(x + 3, y - 2.5f, x + 7, y + 2.5f, ink, 1.5f);
            line(x + 3, y + 2.5f, x + 7, y - 2.5f, ink, 1.5f);
        }
        else
        {
            Pen wave{Color(ink), 1.4f};
            wave.SetLineCap(LineCapRound, LineCapRound, DashCapRound);
            g.DrawArc(&wave, x - 4, y - 4, 8.f, 8.f, -43.f, 86.f);
            if (!focused)
                g.DrawArc(&wave, x - 7, y - 7, 14.f, 14.f, -43.f, 86.f);
        }
        if (focused)
            line(x - 3, y + 8, x + 3, y + 8, ink, 1.6f);
    }
    void shortcut(int index, float x, float y)
    {
        if (index == 0)
        {
            // Local geometry. Nothing is fetched to draw the shortcuts.
            constexpr C colors[]{0xff4285f4, 0xff34a853, 0xfffbbc05, 0xffea4335};
            constexpr float stops[]{0, 51, 153, 207, 316};
            for (int i = 0; i < 4; ++i)
            {
                Pen edge(Color(colors[i]), 4.f);
                g.DrawArc(&edge, x - 8.5f, y - 8.5f, 17.f, 17.f, stops[i], stops[i + 1] - stops[i] + 1);
            }
            SolidBrush blueBar{Color(colors[0])};
            g.FillRectangle(&blueBar, x, y - 1.5f, 10.5f, 3.7f);
        }
        else if (index == 1)
        {
            box(x - 12, y - 8.5f, 24, 17, 4.5f, 0xffff2345);
            const PointF tri[]{{x - 2.7f, y - 4.2f}, {x + 4.8f, y}, {x - 2.7f, y + 4.2f}};
            SolidBrush play{Color(0xffffffff)};
            g.FillPolygon(&play, tri, 3);
        }
        else if (index == 2)
        {
            // Cat silhouette, with a lifted tail and a cutout at the base.
            dot(x, y, 11.3f, 0xfff1f4ff);
            GraphicsPath cat;
            cat.AddBezier(x - 4, y + 11, x - 4, y + 9, x - 3.9f, y + 6, x - 2.8f, y + 5.7f);
            cat.AddBezier(x - 2.8f, y + 5.7f, x - 8, y + 5, x - 9, y, x - 6.2f, y - 3.7f);
            cat.AddLine(x - 6.2f, y - 3.7f, x - 6.4f, y - 7.2f);
            cat.AddLine(x - 6.4f, y - 7.2f, x - 3.1f, y - 5.7f);
            cat.AddBezier(x - 3.1f, y - 5.7f, x - 1, y - 6.5f, x + 1, y - 6.5f, x + 3.1f, y - 5.7f);
            cat.AddLine(x + 3.1f, y - 5.7f, x + 6.4f, y - 7.2f);
            cat.AddLine(x + 6.4f, y - 7.2f, x + 6.2f, y - 3.7f);
            cat.AddBezier(x + 6.2f, y - 3.7f, x + 9, y, x + 8, y + 5, x + 2.8f, y + 5.7f);
            cat.AddBezier(x + 2.8f, y + 5.7f, x + 3.9f, y + 6, x + 4, y + 9, x + 4, y + 11);
            cat.CloseFigure();
            SolidBrush ink{Color(field)};
            g.FillPath(&ink, &cat);
            Pen tail(Color(field), 1.3f);
            g.DrawBezier(&tail, x - 3, y + 8, x - 8, y + 9, x - 6, y + 6, x - 9, y + 5);
        }
        else
            book(x, y, .96f);
    }
    void house(float x, float y, C ink)
    {
        if (!visible(x - 8, y - 8, 16, 16))
            return;
        const std::array<PointF, 3> roof{PointF{x - 6.6f, y - .6f}, {x, y - 6.6f}, {x + 6.6f, y - .6f}};
        const std::array<PointF, 8> walls{PointF{x - 5, y - 1.8f}, {x - 5, y + 5.6f}, {x - 1.6f, y + 5.6f},
                                          {x - 1.6f, y + 2},       {x + 1.6f, y + 2}, {x + 1.6f, y + 5.6f},
                                          {x + 5, y + 5.6f},       {x + 5, y - 1.8f}};
        Pen pen{Color(ink), 1.4f};
        pen.SetLineCap(LineCapRound, LineCapRound, DashCapRound);
        pen.SetLineJoin(LineJoinRound);
        g.DrawLines(&pen, roof.data(), static_cast<int>(roof.size()));
        g.DrawLines(&pen, walls.data(), static_cast<int>(walls.size()));
    }
    void clock(float x, float y, C ink)
    {
        Pen rim{Color(ink), 1.25f};
        g.DrawEllipse(&rim, x - 5.7f, y - 5.7f, 11.4f, 11.4f);
        line(x, y - 3, x, y, ink, 1.25f);
        line(x, y, x + 2.5f, y + 1.5f, ink, 1.25f);
    }
    void pin(float x, float y, float s, C ink)
    {
        line(x - 4 * s, y - 7 * s, x + 4 * s, y - 7 * s, ink);
        for (float d : {-1.f, 1.f})
        {
            line(x + 3 * d * s, y - 6 * s, x + 3 * d * s, y - s, ink);
            line(x + 3 * d * s, y - s, x + 6 * d * s, y + 2 * s, ink);
        }
        line(x - 6 * s, y + 2 * s, x + 6 * s, y + 2 * s, ink);
        line(x, y + 2 * s, x, y + 8 * s, ink);
    }
    void globe(float x, float y, C ink)
    {
        if (!visible(x - 9, y - 9, 18, 18))
            return;
        Pen pen{Color(ink), 1.3f};
        g.DrawEllipse(&pen, x - 7.5f, y - 7.5f, 15.f, 15.f);
        g.DrawEllipse(&pen, x - 3.2f, y - 7.5f, 6.4f, 15.f);
        line(x - 7, y, x + 7, y, ink, 1.2f);
    }
    void gauge(float x, float y, int mode)
    {
        if (!visible(x - 9, y - 9, 18, 19))
            return;
        const C ink = mode == 0 ? 0xff86e4c7 : mode == 1 ? blue : 0xffffc481;
        Pen pen{Color(ink), 1.6f};
        pen.SetLineCap(LineCapRound, LineCapRound, DashCapRound);
        g.DrawArc(&pen, x - 7.5f, y - 6.5f, 15.f, 15.f, 150.f, 240.f);
        dot(x, y + 1.5f, 1.8f, ink);
        line(x, y + 1.5f, x + (float(mode) - 1.f) * 4.3f, y - (mode == 1 ? 4.f : 1.f), ink);
    }
    void book(float x, float y, float s)
    {
        constexpr C ink = 0xff90ebd0;
        for (const float side : {-1.f, 1.f})
        {
            const float edge = x + side * 11 * s;
            line(x, y - 6 * s, edge, y - 9 * s, ink, 1.6f * s);
            line(edge, y - 9 * s, edge, y + 6 * s, ink, 1.6f * s);
            line(edge, y + 6 * s, x, y + 9 * s, ink, 1.6f * s);
        }
        line(x, y - 6 * s, x, y + 9 * s, ink, 1.6f * s);
    }
    void lock(float x, float y, float s, C color)
    {
        if (!visible(x - 9 * s, y - 11 * s, 18 * s, 22 * s))
            return;
        Pen p{Color(color), 1.7f * s};
        g.DrawArc(&p, x - 4 * s, y - 9 * s, 8 * s, 9 * s, 180.f, 180.f);
        line(x - 4 * s, y - 4 * s, x - 4 * s, y - 1 * s, color, 1.7f * s);
        line(x + 4 * s, y - 4 * s, x + 4 * s, y - 1 * s, color, 1.7f * s);
        box(x - 7 * s, y - 2 * s, 14 * s, 10 * s, 2.5f * s, color);
        dot(x, y + 2.5f * s, 1.4f * s, bar);
    }
    void shield(float x, float y, float s, C color)
    {
        if (!visible(x - 10 * s, y - 12 * s, 20 * s, 24 * s))
            return;
        GraphicsPath path;
        path.AddLine(x, y - 10 * s, x + 8 * s, y - 7 * s);
        path.AddBezier(x + 8 * s, y - 7 * s, x + 8 * s, y + 4 * s, x + 7 * s, y + 6 * s, x, y + 10 * s);
        path.AddBezier(x, y + 10 * s, x - 7 * s, y + 6 * s, x - 8 * s, y + 4 * s, x - 8 * s, y - 7 * s);
        path.CloseFigure();
        Pen pen{Color(color), 1.6f * s};
        pen.SetLineJoin(LineJoinRound);
        g.DrawPath(&pen, &path);
        line(x - 3 * s, y, x - 1 * s, y + 2 * s, color, 1.6f * s);
        line(x - 1 * s, y + 2 * s, x + 3.5f * s, y - 2.5f * s, color, 1.6f * s);
    }
    void download(float x, float y, float s, C color)
    {
        line(x, y - 9 * s, x, y + 3 * s, color, 1.8f * s);
        line(x - 5 * s, y - 1 * s, x, y + 4 * s, color, 1.8f * s);
        line(x, y + 4 * s, x + 5 * s, y - 1 * s, color, 1.8f * s);
        line(x - 8 * s, y + 8 * s, x + 8 * s, y + 8 * s, color, 1.8f * s);
        line(x - 8 * s, y + 8 * s, x - 8 * s, y + 5 * s, color, 1.8f * s);
        line(x + 8 * s, y + 8 * s, x + 8 * s, y + 5 * s, color, 1.8f * s);
    }
};
} // namespace art
