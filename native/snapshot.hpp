#pragma once
// Work on the frozen page only. The overlay is never copied into the result.
namespace snap
{
enum class Drag
{
    None,
    Draw,
    Move,
    Corner
};
enum Button
{
    None,
    All,
    Copy,
    Save,
    Cancel
};
constexpr int copyResult = 100;
struct Selection
{
    Gdiplus::Bitmap *frame;
    RECT bounds;
    int test;
    RECT box{}, before{};
    POINT anchor{};
    Drag drag{};
    Button hot{}, pressed{};
    bool tracking{};
    ULONGLONG reveal{};
    LONG width() const
    {
        return bounds.right - bounds.left;
    }
    LONG height() const
    {
        return bounds.bottom - bounds.top;
    }
    bool selected() const
    {
        return !IsRectEmpty(&box);
    }
    float barScale() const
    {
        return std::min({ui.scale, float(width()) / 378.f, float(height()) / 116.f});
    }
    RECT bar() const
    {
        const auto scale = barScale();
        LONG w = LONG(354 * scale);
        LONG top = height() - LONG(72 * scale);
        if (selected() && box.bottom > top && box.top > LONG(72 * scale))
            top = LONG(16 * scale);
        if (reveal)
            top += LONG(9 * scale * (1.f - vh_ease(GetTickCount64() - reveal, 110)));
        return {(width() - w) / 2, top, (width() + w) / 2, top + LONG(54 * scale)};
    }
    Button button(POINT p) const
    {
        const auto r = bar();
        if (!PtInRect(&r, p))
            return None;
        const float x = (p.x - r.left) / barScale();
        return x < 89 ? All : x < 178 ? Copy : x < 268 ? Save : Cancel;
    }
    // Corners keep the opposite point fixed, even when edges cross.
    int corner(POINT pt) const
    {
        if (!selected())
            return -1;
        const LONG radius = ui.px(9);
        for (int n = 0; n < 4; n++)
            if (std::abs(pt.x - ((n & 1) ? box.right : box.left)) <= radius &&
                std::abs(pt.y - ((n & 2) ? box.bottom : box.top)) <= radius)
                return n;
        return -1;
    }
    void begin(POINT pt)
    {
        before = box;
        anchor = pt;
        const int n = corner(pt);
        if (n >= 0)
        {
            drag = Drag::Corner;
            anchor = {(n & 1) ? box.left : box.right, (n & 2) ? box.top : box.bottom};
        }
        else if (PtInRect(&box, pt))
            drag = Drag::Move;
        else
        {
            drag = Drag::Draw;
            box = {};
        }
    }
    void update(POINT pt)
    {
        pt.x = std::clamp(pt.x, 0L, width());
        pt.y = std::clamp(pt.y, 0L, height());
        if (drag == Drag::Move)
        {
            box = before;
            OffsetRect(&box, std::clamp(pt.x - anchor.x, -before.left, width() - before.right),
                       std::clamp(pt.y - anchor.y, -before.top, height() - before.bottom));
        }
        else
            box = {std::min(pt.x, anchor.x), std::min(pt.y, anchor.y), std::max(pt.x, anchor.x),
                   std::max(pt.y, anchor.y)};
    }
    void action(HWND dlg, Button b)
    {
        if (b == All)
        {
            box = {0, 0, width(), height()};
            InvalidateRect(dlg, nullptr, FALSE);
        }
        else if (b == Cancel)
            EndDialog(dlg, IDCANCEL);
        else if (b == Copy || b == Save)
        {
            if (!selected())
                box = {0, 0, width(), height()};
            EndDialog(dlg, b == Copy ? copyResult : IDOK);
        }
    }
    void paint(HDC dc, int left, int top)
    {
        using namespace Gdiplus;
        Canvas c(dc, 1.f, left, top);
        c.g.DrawImage(frame, 0, 0, int(width()), int(height()));
        const auto saved = c.g.Save();
        if (selected())
            c.g.ExcludeClip(Rect(box.left, box.top, box.right - box.left, box.bottom - box.top));
        SolidBrush dim(Color(117, 5, 12, 27));
        c.g.FillRectangle(&dim, 0, 0, int(width()), int(height()));
        c.g.Restore(saved);
        if (selected())
        {
            const auto x = float(box.left), y = float(box.top), w = float(box.right - box.left),
                       h = float(box.bottom - box.top);
            Pen outline(Color(0xff86caff), 2.f * ui.scale);
            c.g.DrawRectangle(&outline, x, y, w, h);
            for (float a : {x, x + w})
                for (float b : {y, y + h})
                {
                    c.dot(a, b, 5 * ui.scale, 0xff2081d4);
                    c.dot(a, b, 3.5f * ui.scale, art::white);
                }
            const float scale = barScale();
            const float sx = std::clamp(x + w * .5f - 61 * scale, 6 * scale, width() - 128 * scale);
            const float sy =
                y >= 36 * scale ? y - 34 * scale : std::min(y + 8 * scale, height() - 32 * scale);
            wchar_t size[48]{};
            swprintf_s(size, L"%ld × %ld px", box.right - box.left, box.bottom - box.top);
            c.box(sx, sy, 122 * scale, 26 * scale, 8 * scale, 0xf0121c30);
            c.label(size, sx, sy, 122 * scale, 26 * scale, 12.5f * scale, art::white);
        }
        if (drag != Drag::None)
            return;
        const auto r = bar();
        c.g.TranslateTransform(float(r.left), float(r.top));
        c.g.ScaleTransform(barScale(), barScale());
        c.g.GetVisibleClipBounds(&c.clip);
        if (!selected())
        {
            c.box(11, -44, 332, 34, 12, 0xf2121c30);
            c.label(L"Arraste para recortar   ·   Esc para cancelar", 11, -44, 332, 34, 13, art::white);
        }
        c.box(0, 0, 354, 54, 17, 0xff101a2c, 0xff435573);
        const wchar_t *labels[]{L"Tudo", L"Copiar", L"Salvar", L"Cancelar"};
        for (int i = 0; i < 4; i++)
        {
            const float x = 7 + i * 86.f;
            const auto buttonId = Button(i + 1);
            const bool primary = buttonId == Save, over = hot == buttonId;
            if (primary || over)
                c.box(x, 7, 82, 40, 11, primary ? (over ? 0xffb4d9ff : 0xff91c4ff) : 0xff263853);
            const auto ink = primary ? 0xff0c2241 : art::white;
            c.label(labels[i], x, 7, 82, 23, 13.5f, ink, false, true, L"Segoe UI Semibold");
            const wchar_t *keys[]{L"Ctrl+A", L"Ctrl+C", L"Enter", L"Esc"};
            c.label(keys[i], x, 27, 82, 17, 11, primary ? 0xff27486e : 0xffb4c6df);
        }
    }
};
void invalidateBar(HWND dlg, const Selection &s)
{
    RECT r = s.bar();
    InflateRect(&r, 3, ui.px(12));
    if (!s.selected())
        r.top -= ui.px(45);
    InvalidateRect(dlg, &r, FALSE);
}
INT_PTR CALLBACK selectArea(HWND dlg, UINT msg, WPARAM wp, LPARAM lp) noexcept
{
    auto *s = reinterpret_cast<Selection *>(GetWindowLongPtr(dlg, DWLP_USER));
    if (msg == WM_INITDIALOG)
    {
        s = reinterpret_cast<Selection *>(lp);
        SetWindowLongPtr(dlg, DWLP_USER, lp);
        auto r = s->bounds;
        if (!s->test && ui.tabMotion.enabled && SetTimer(dlg, 1, 15, nullptr))
            s->reveal = GetTickCount64();
        if (!SetWindowPos(dlg, HWND_TOP, r.left, r.top, s->width(), s->height(), SWP_SHOWWINDOW))
            EndDialog(dlg, -1);
#ifdef VH_DEV
        else if (s->test)
        {
            auto drag = [dlg](int x, int y, int a, int b) {
                SendMessage(dlg, WM_LBUTTONDOWN, MK_LBUTTON, MAKELPARAM(x, y));
                SendMessage(dlg, WM_MOUSEMOVE, MK_LBUTTON, MAKELPARAM(a, b));
                SendMessage(dlg, WM_LBUTTONUP, 0, MAKELPARAM(a, b));
            };
            drag(90, 64, 4, 4);
            UpdateWindow(dlg);
            if (s->test == 3)
                SendMessage(dlg, WM_COMMAND, IDCANCEL, 0);
            else
            {
                if (s->test == 2)
                    s->action(dlg, All);
                else
                {
                    drag(45, 34, 65, 54);
                    if (s->box.left != 24 || s->box.top != 24)
                    {
                        EndDialog(dlg, -6);
                        return TRUE;
                    }
                    drag(110, 84, 56, 48);
                }
                UpdateWindow(dlg);
                const RECT bar = s->bar();
                const auto pt = MAKELPARAM(bar.left + LONG(220 * s->barScale()), (bar.top + bar.bottom) / 2);
                SendMessage(dlg, WM_LBUTTONDOWN, MK_LBUTTON, pt);
                SendMessage(dlg, WM_LBUTTONUP, 0, pt);
                if (s->drag != Drag::None || s->pressed != None)
                    EndDialog(dlg, -7);
            }
        }
#endif
        return TRUE;
    }
    if (!s)
        return FALSE;
    const POINT pt{GET_X_LPARAM(lp), GET_Y_LPARAM(lp)};
    switch (msg)
    {
    case WM_TIMER:
        if (wp != 1)
            return FALSE;
        if (GetTickCount64() - s->reveal >= 110)
        {
            KillTimer(dlg, 1);
            s->reveal = 0;
        }
        invalidateBar(dlg, *s);
        return TRUE;
    case WM_SETCURSOR: {
        POINT mouse{};
        GetCursorPos(&mouse);
        ScreenToClient(dlg, &mouse);
        const int n = s->corner(mouse);
        const auto cursor = s->button(mouse) != None   ? IDC_HAND
                            : n >= 0                   ? ((n == 0 || n == 3) ? IDC_SIZENWSE : IDC_SIZENESW)
                            : PtInRect(&s->box, mouse) ? IDC_SIZEALL
                                                       : IDC_CROSS;
        SetCursor(LoadCursor(nullptr, cursor));
        return TRUE;
    }
    case WM_ERASEBKGND:
        return TRUE;
    case WM_CLOSE:
    case WM_CANCELMODE:
    case WM_RBUTTONUP:
        EndDialog(dlg, IDCANCEL);
        return TRUE;
    case WM_COMMAND:
        if (LOWORD(wp) == IDCANCEL)
            s->action(dlg, Cancel);
        else if (LOWORD(wp) == IDOK && s->drag == Drag::None)
            s->action(dlg, Save);
        else
            return FALSE;
        return TRUE;
    case WM_KEYDOWN:
        if (wp == VK_ESCAPE)
            s->action(dlg, Cancel);
        else if (s->drag != Drag::None)
            return TRUE;
        else if (wp == VK_RETURN)
            s->action(dlg, Save);
        else if (GetKeyState(VK_CONTROL) < 0 && wp == 'A')
            s->action(dlg, All);
        else if (GetKeyState(VK_CONTROL) < 0 && wp == 'C')
            s->action(dlg, Copy);
        else
            return FALSE;
        return TRUE;
    case WM_CAPTURECHANGED:
        if (s->drag != Drag::None || s->pressed != None)
            EndDialog(dlg, IDCANCEL);
        return TRUE;
    case WM_LBUTTONDOWN:
        KillTimer(dlg, 1);
        s->reveal = 0;
        SetCapture(dlg);
        if (GetCapture() != dlg)
            return TRUE;
        s->pressed = s->hot = s->button(pt);
        if (s->pressed == None)
            s->begin(pt);
        InvalidateRect(dlg, nullptr, FALSE);
        return TRUE;
    case WM_MOUSELEAVE:
        s->tracking = false;
        s->hot = None;
        invalidateBar(dlg, *s);
        return TRUE;
    case WM_MOUSEMOVE:
    case WM_LBUTTONUP:
        if (s->drag != Drag::None)
        {
            const auto old = s->box;
            s->update(pt);
            if (msg == WM_LBUTTONUP)
            {
                if (!s->selected())
                    s->box = s->before;
                s->drag = Drag::None;
                ReleaseCapture();
                InvalidateRect(dlg, nullptr, FALSE);
            }
            else
            {
                RECT dirty{};
                UnionRect(&dirty, &old, &s->box);
                InflateRect(&dirty, ui.px(132), ui.px(45));
                InvalidateRect(dlg, &dirty, FALSE);
            }
            return TRUE;
        }
        if (!s->tracking)
        {
            TRACKMOUSEEVENT e{sizeof(e), TME_LEAVE, dlg, 0};
            s->tracking = TrackMouseEvent(&e) != FALSE;
        }
        if (auto next = s->button(pt); next != s->hot)
        {
            s->hot = next;
            invalidateBar(dlg, *s);
        }
        if (msg == WM_LBUTTONUP && s->pressed != None)
        {
            const auto choice = std::exchange(s->pressed, None);
            ReleaseCapture();
            if (choice == s->hot)
                s->action(dlg, choice);
        }
        return TRUE;
    case WM_PAINT: {
        art::PaintSession paint(dlg);
        if (!paint.dc)
            return TRUE;
        const auto r = paint.ps.rcPaint;
        const int w = r.right - r.left, h = r.bottom - r.top;
        if (w <= 0 || h <= 0)
            return TRUE;
        art::FrameBuffer layer(paint.dc, w, h, true);
        if (layer)
        {
            s->paint(layer.dc, r.left, r.top);
            BitBlt(paint.dc, r.left, r.top, w, h, layer.dc, 0, 0, SRCCOPY);
        }
        else
            s->paint(paint.dc, 0, 0);
        return TRUE;
    }
    }
    return FALSE;
}
} // namespace snap
// Both streams are borrowed IStream pointers owned by the UI thread for this call only.
// Return 1 for a crop, 2 for the original PNG, 0 for cancel/copy, -1 for failure.
extern "C" int vh_crop(IStream *source, IStream *out, int test, const RECT *viewport) noexcept
{
    using namespace Gdiplus;
    if (!source || !out || !ui.token || ui.privacy() || FAILED(source->Seek({}, STREAM_SEEK_SET, nullptr)))
        return -1;
    try
    {
        Bitmap image(source, FALSE);
        if (image.GetLastStatus() != Ok || image.GetWidth() > 16384 || image.GetHeight() > 16384)
            return -1;
        RECT client{};
        if (!viewport || !GetClientRect(ui.root, &client))
            return -1;
        // The selected controller can occupy either split pane. Never anchor
        // a page snapshot to the other pane or to the browser chrome.
        RECT bounds = *viewport;
        if (bounds.left < 0 || bounds.top < 0 || bounds.right > client.right ||
            bounds.bottom > client.bottom || bounds.right <= bounds.left || bounds.bottom <= bounds.top)
            return -2;
        const LONG width = bounds.right - bounds.left, height = bounds.bottom - bounds.top;
        const LONG pixelsX = LONG(image.GetWidth()), pixelsY = LONG(image.GetHeight());
        // Fractional display scales can round a capture differently by a pixel.
        if (std::abs(pixelsX - width) > 1 || std::abs(pixelsY - height) > 1)
            return -2;
        POINT origin{};
        if (!ClientToScreen(ui.root, &origin))
            return -1;
        OffsetRect(&bounds, origin.x, origin.y);
        snap::Selection s{&image, bounds, test};
        const auto choice = DialogBoxParam(GetModuleHandle(nullptr), MAKEINTRESOURCE(230), ui.root,
                                           snap::selectArea, reinterpret_cast<LPARAM>(&s));
        if (choice != IDOK && choice != snap::copyResult)
            return choice == IDCANCEL ? 0 : choice < 0 ? int(choice) : -3;
        RECT r = s.box;
        // Preserve the original PNG when the entire viewport was selected.
        if (r.left == 0 && r.top == 0 && r.right == width && r.bottom == height)
            r = {0, 0, pixelsX, pixelsY};
        else
        {
            // Keep edge selections inside the bitmap, including a selection
            // spanning one entire axis on a fractionally scaled monitor.
            OffsetRect(&r, std::clamp(pixelsX - r.right, -r.left, 0L),
                       std::clamp(pixelsY - r.bottom, -r.top, 0L));
            r.right = std::min(r.right, pixelsX);
            r.bottom = std::min(r.bottom, pixelsY);
        }
        if (r.left < 0 || r.top < 0 || r.right > LONG(image.GetWidth()) ||
            r.bottom > LONG(image.GetHeight()) || r.left >= r.right || r.top >= r.bottom)
            return -4;
        std::unique_ptr<Bitmap> crop;
        Bitmap *result = &image;
        if (r.left || r.top || r.right != LONG(image.GetWidth()) || r.bottom != LONG(image.GetHeight()))
        {
            crop.reset(image.Clone(INT(r.left), INT(r.top), INT(r.right - r.left), INT(r.bottom - r.top),
                                   PixelFormat32bppARGB));
            if (!crop || crop->GetLastStatus() != Ok)
                return -5;
            result = crop.get();
        }
        if (choice == snap::copyResult)
        {
            HBITMAP bitmap{};
            if (result->GetHBITMAP(Color(255, 255, 255, 255), &bitmap) != Ok || !bitmap)
                return -1;
            bool copied = false;
            if (OpenClipboard(ui.root))
            {
                copied = EmptyClipboard() && SetClipboardData(CF_BITMAP, bitmap) != nullptr;
                CloseClipboard();
            }
            // Successful transfer makes the handle the clipboard's property.
            if (!copied)
                DeleteObject(bitmap);
            return copied ? 0 : -1;
        }
        if (!crop)
            return 2;
        constexpr CLSID png{0x557cf406, 0x1a04, 0x11d3, {0x9a, 0x73, 0x00, 0x00, 0xf8, 0x1e, 0xf3, 0x2e}};
        return crop->Save(out, &png) == Ok ? 1 : -8;
    }
    catch (...)
    {
        return -1;
    }
}
