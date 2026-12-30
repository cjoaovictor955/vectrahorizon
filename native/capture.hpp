#pragma once
// Compiled only for the stdio development server. Never capture the desktop.
#include <vfw.h>
#include <wrl/client.h>

// Use the real dialog and list box with a disposable catalog. A filtered row
// must still address its original project link when activated.
extern "C" int vh_test_work_filter() noexcept
{
    try
    {
        const work::Row rows[] = {{L"Janela", L"", 0, 0}, {L"Grupo", L"", 0, 0},
                                  {L"Referências", L"", 3, 1}, {L"example.org", L"/um", 0, 0},
                                  {L"example.org", L"/dois", 0, 2}, {L"example.org", L"/tres", 0, 0}};
        int result[3]{-1, -1, -1};
        wchar_t name[33]{};
        work::Board board;
        board.sections = {rows, rows + 1, rows + 2};
        board.selection = result;
        board.name = name;
        const auto run = [](HWND win, UINT msg, WPARAM wp, LPARAM lp) noexcept -> INT_PTR {
            const auto handled = work::dialog(win, msg, wp, lp);
            if (msg != WM_INITDIALOG)
                return handled;
            const HWND field = GetDlgItem(win, work::Search);
            const HWND list = GetDlgItem(win, work::Links);
            const HWND queue = GetDlgItem(win, work::Queue);
            if (!field || !list || !queue || !SetWindowTextW(field, L"ausente") || IsWindowEnabled(queue) ||
                SendMessage(list, LB_GETCOUNT, 0, 0) != 0 || IsWindowEnabled(GetDlgItem(win, work::Open)))
                return EndDialog(win, -1);
            SendMessage(field, WM_KEYDOWN, VK_ESCAPE, 0);
            if (GetWindowTextLengthW(field) || SendMessage(list, LB_GETCOUNT, 0, 0) != 3 ||
                !SetWindowTextW(field, L"s") || SendMessage(list, LB_GETCOUNT, 0, 0) != 2 ||
                SendMessage(list, LB_SETCURSEL, 1, 0) != 1)
                return EndDialog(win, -1);
            // Cancelling removal must leave the second filtered result selected.
            SendMessage(win, WM_COMMAND, MAKEWPARAM(work::Remove, BN_CLICKED), 0);
            if (IsWindowEnabled(list))
                return EndDialog(win, -1);
            SendMessage(win, WM_COMMAND, MAKEWPARAM(work::Back, BN_CLICKED), 0);
            if (!IsWindowEnabled(list) || SendMessage(list, LB_GETCOUNT, 0, 0) != 2 ||
                SendMessage(list, LB_GETCURSEL, 0, 0) != 1 ||
                !SetWindowTextW(field, L"DOIS") || SendMessage(list, LB_GETCOUNT, 0, 0) != 1 ||
                !IsWindowEnabled(GetDlgItem(win, work::Open)) || IsWindowEnabled(queue))
                return EndDialog(win, -1);
            PostMessage(win, WM_CLOSE, 0, 0); // Cancel if the Open command stops being handled.
            SendMessage(win, WM_COMMAND, MAKEWPARAM(work::Open, BN_CLICKED), 0);
            return FALSE;
        };
        const auto selected = DialogBoxParam(GetModuleHandle(nullptr), MAKEINTRESOURCE(230), ui.root, run,
                                             reinterpret_cast<LPARAM>(&board));
        if (selected != 6 || result[0] != 0 || result[1] != 1)
            return false;
        // A filtered batch carries original positions, including the queued
        // match. Rust excludes already-open links before checking capacity.
        work::Board batch;
        batch.sections = board.sections;
        batch.selection = result;
        batch.name = name;
        const auto queueMatches = [](HWND win, UINT msg, WPARAM wp, LPARAM lp) noexcept -> INT_PTR {
            const auto handled = work::dialog(win, msg, wp, lp);
            if (msg != WM_INITDIALOG)
                return handled;
            const HWND queue = GetDlgItem(win, work::Queue);
            if (!SetDlgItemTextW(win, work::Search, L"s") || !IsWindowEnabled(queue) ||
                !(GetWindowLongW(queue, GWL_STYLE) & WS_VISIBLE))
                return EndDialog(win, -1);
            PostMessage(win, WM_CLOSE, 0, 0);
            SendMessage(win, WM_COMMAND, MAKEWPARAM(work::Queue, BN_CLICKED), 0);
            return FALSE;
        };
        const auto queued = DialogBoxParam(GetModuleHandle(nullptr), MAKEINTRESOURCE(230), ui.root,
                                           queueMatches, reinterpret_cast<LPARAM>(&batch));
        return queued == 5 && result[0] == 0 && batch.visibleMask[0] == 6 && batch.visibleMask[1] == 0;
    }
    catch (...)
    {
        return false;
    }
}

extern "C" int vh_test_download_pages() noexcept
{
    if (ui.page || !ui.rows.empty())
        return false;
    struct Restore
    {
        ~Restore()
        {
            ui.rows.clear();
            ui.page = ui.scroll = ui.keyFocus = 0;
            ui.sheetHits.clear();
            ui.placeSheet();
        }
    } restore;
    try
    {
        ui.page = 1;
        for (std::uint64_t i = 1; i <= 8; ++i)
            ui.rows.push_back({i, L"Exemplo.pdf", L"Em andamento", L"Pausar", L"Cancelar", 35, false, false});
        if (!ui.placeSheet())
            return false;
        const auto click = [](int action) {
            UpdateWindow(ui.sheet);
            for (const auto &hit : ui.sheetHits)
                if (hit.action == action && ui.hit(hit.x + hit.w / 2, hit.y + 16, true) == action)
                {
                    ui.activate(action);
                    return true;
                }
            return false;
        };
        const int step = panel_design::visible(ui.sheetHeight, int(ui.rows.size()));
        if (step < 1 || step > 3 || !click(panel_design::older) || ui.scroll != step)
            return false;
        if (!click(panel_design::newer) || ui.scroll)
            return false;
        UpdateWindow(ui.sheet);
        ui.keyFocus = Primary;
        std::swap(ui.rows[0], ui.rows[1]);
        InvalidateRect(ui.sheet, nullptr, FALSE);
        UpdateWindow(ui.sheet);
        return ui.keyFocus == Primary + 1;
    }
    catch (...)
    {
        return false;
    }
}

// Exercise the actual modeless editor and hit targets on the disposable profile.
extern "C" int vh_test_style() noexcept
{
    try
    {
        namespace ed = custom::editor;
        auto &d = ed::dialog;
        if (!d.win || !ui.home || !ui.panel || ui.page || ui.privacy())
            return 0;
        const auto initial = custom::current;
        const auto click = [&](int id) {
            SendMessage(d.win,WM_COMMAND,MAKEWPARAM(id,BN_CLICKED),LPARAM(d.child(id)));
        };
        click(ed::Theme+2);
        click(ed::Accent+4);
        click(ed::Tabs);
        SendMessage(d.child(ed::Width),TBM_SETPOS,TRUE,0);
        SendMessage(d.win,WM_HSCROLL,0,LPARAM(d.child(ed::Width)));
        click(ed::Home);
        click(ed::Backdrop+2);
        click(ed::Clock);
        UpdateWindow(ui.panel);
        if (custom::current.theme != 2 || custom::current.accent != 4 ||
            custom::current.width != 110 || !custom::timer || ui.stripLayout().width != 110)
            return 0;
        const auto center = [](int action) -> LPARAM {
            for (auto &r : ui.hits)
                if (r.action == action)
                    return MAKELPARAM(ui.px(r.x+r.w/2),ui.px(r.y+r.h/2));
            return 0;
        };
        const LPARAM first = center(Google), second = center(Youtube);
        if (!first || !second)
            return 0;
        SendMessage(ui.panel, WM_LBUTTONDOWN, MK_LBUTTON, first);
        SendMessage(ui.panel, WM_MOUSEMOVE, MK_LBUTTON, second);
        SendMessage(ui.panel, WM_LBUTTONUP, 0, second);
        if (custom::current.tiles[0] != 1 || ui.startFocus(Address,false) != Youtube)
            return 0;
        auto packed = custom::pack(custom::current);
        custom::Style test;
        if (!custom::unpack(packed,test) || test.tiles != custom::current.tiles)
            return 0;
        packed.tiles.fill(2);
        if (custom::unpack(packed,test))
            return 0;
        click(ed::CancelEdit);
        return !d.win && custom::current.tiles == initial.tiles && custom::current.theme == initial.theme &&
               custom::current.width == initial.width && !custom::timer;
    }
    catch (...) {return 0;}
}

// Windows supplies the data object, including allocation ownership and format
// negotiation. Only the pointer gesture itself is replaced by direct callbacks.
extern "C" int vh_test_link_drop() noexcept
{
    if (!linksRegistered || ui.tabs.size() != 1 || ui.locked || ui.page)
        return 0;
    Microsoft::WRL::ComPtr<IDataObject> object;
    if (FAILED(SHCreateDataObject(nullptr, 0, nullptr, nullptr, IID_PPV_ARGS(&object))))
        return 0;
    constexpr wchar_t text[] = L"https://fixture.invalid/watch";
    FORMATETC fmt{CF_UNICODETEXT, nullptr, DVASPECT_CONTENT, -1, TYMED_HGLOBAL};
    STGMEDIUM medium{};
    medium.tymed = TYMED_HGLOBAL;
    medium.hGlobal = GlobalAlloc(GMEM_MOVEABLE, sizeof(text));
    if (!medium.hGlobal)
        return 0;
    void *buffer = GlobalLock(medium.hGlobal);
    if (!buffer)
    {
        ReleaseStgMedium(&medium);
        return 0;
    }
    memcpy(buffer, text, sizeof(text));
    GlobalUnlock(medium.hGlobal);
    if (FAILED(object->SetData(&fmt, &medium, TRUE)))
    {
        ReleaseStgMedium(&medium);
        return 0;
    }
    POINT p{ui.px(90), ui.px(20)};
    if (!ClientToScreen(ui.panel, &p))
        return 0;
    POINTL point{p.x, p.y};
    LinkTarget receiver;
    DWORD effect = DROPEFFECT_MOVE;
    receiver.DragEnter(object.Get(), 0, point, &effect);
    if (effect != DROPEFFECT_NONE || ui.linkOver)
        return 0;
    effect = DROPEFFECT_COPY;
    receiver.DragOver(0, point, &effect);
    if (effect != DROPEFFECT_COPY || !ui.linkOver)
        return 0;
    receiver.Drop(object.Get(), 0, point, &effect);
    return effect == DROPEFFECT_COPY && !ui.linkOver;
}

namespace
{
struct Screen
{
    RECT work{};
    long long area{};
};
BOOL CALLBACK find_secondary(HMONITOR monitor, HDC, LPRECT, LPARAM context) noexcept
{
    MONITORINFO info{sizeof(info)};
    if (GetMonitorInfo(monitor, &info) && !(info.dwFlags & MONITORINFOF_PRIMARY))
    {
        auto &best = *reinterpret_cast<Screen *>(context);
        RECT r = info.rcWork;
        auto area = static_cast<long long>(r.right - r.left) * (r.bottom - r.top);
        if (area > best.area)
            best = {r, area};
    }
    return TRUE;
}
} // namespace

extern "C" int vh_display(int compact) noexcept
{
    Screen best{};
    if (!EnumDisplayMonitors(nullptr, nullptr, find_secondary, reinterpret_cast<LPARAM>(&best)) || !best.area)
    {
        ShowWindow(ui.root, SW_HIDE);
        return 0;
    }
    RECT r = best.work;
    int w = std::min(1200L, r.right - r.left), h = std::min(820L, r.bottom - r.top);
    if (!SetWindowPos(ui.root, nullptr, r.left + (r.right - r.left - w) / 2,
                      r.top + (r.bottom - r.top - h) / 2, w, h, SWP_NOZORDER | SWP_NOACTIVATE))
        return -1;
    MONITORINFO info{sizeof(info)};
    if (!GetMonitorInfo(MonitorFromWindow(ui.root, MONITOR_DEFAULTTONULL), &info) ||
        (info.dwFlags & MONITORINFOF_PRIMARY))
    {
        ShowWindow(ui.root, SW_HIDE);
        return 0;
    }
    // A DPI transition may have resized the window during SetWindowPos.
    RECT actual{};
    if (!GetWindowRect(ui.root, &actual))
        return -1;
    const float scale = float(GetDpiForWindow(ui.root)) / 96.f;
    w = std::min(int((compact ? 584 : 1200) * scale), int(r.right - r.left));
    h = std::min(int((compact ? 524 : 820) * scale), int(r.bottom - r.top));
    if (!SetWindowPos(ui.root, nullptr, r.left + (r.right - r.left - w) / 2,
                      r.top + (r.bottom - r.top - h) / 2, w, h, SWP_NOZORDER | SWP_NOACTIVATE) ||
        !GetWindowRect(ui.root, &actual) || actual.left < r.left || actual.right > r.right ||
        actual.top < r.top || actual.bottom > r.bottom)
    {
        ShowWindow(ui.root, SW_HIDE);
        return 0;
    }
    // SW_SHOWNOACTIVATE alone does not relinquish existing keyboard focus
    // after an edit control or the WebView activated our test window.
    if (GetForegroundWindow() == ui.root)
        ShowWindow(ui.root, SW_HIDE);
    ShowWindow(ui.root, SW_SHOWNOACTIVATE);
    // The test window never takes foreground focus. Allow a benchmark to
    // exercise normal timed transitions without stealing keyboard input.
    wchar_t motion[2]{};
    ui.testMotion = GetEnvironmentVariableW(L"VH_TEST_MOTION", motion, 2) == 1 && motion[0] == L'1';
    return 1;
}

extern "C" double vh_test_link(int x, int y) noexcept
{
    if (!ui.reading() || !UpdateWindow(ui.panel))
        return -1;
    ui.readerPixels = 0;
    const int flags = ui.readInput(1, x, y);
    if (!(flags & 2) || bool(flags & 4) != (x >= 0) || !UpdateWindow(ui.panel) || !GdiFlush())
        return -1;
    return ui.readerPixels / (double(ui.px(ui.w)) * (ui.px(ui.h) - ui.px(readingTop)));
}

// Replacing the active start tab must remove the previous highlight,
// even when both tabs share the same unchanging background.
extern "C" int vh_test_home_switch(int prepare) noexcept
{
    static POINT shortcut{};
    if (!ui.home || ui.privacy() || ui.page || ui.locked)
        return 0;
    if (prepare)
    {
        ui.changeHover(Google);
        if (!UpdateWindow(ui.panel))
            return 0;
        for (const auto &r : ui.hits)
            if (r.action == Google)
            {
                shortcut = {ui.px(r.x + r.w / 2), ui.px(r.y + r.h / 2)};
                return 1;
            }
        return 0;
    }
    HRGN damage = CreateRectRgn(0, 0, 0, 0);
    if (!damage)
        return 0;
    const bool covered =
        GetUpdateRgn(ui.panel, damage, FALSE) > NULLREGION && PtInRegion(damage, shortcut.x, shortcut.y);
    DeleteObject(damage);
    return !ui.hover && covered && UpdateWindow(ui.panel);
}

// Keep the cursor at the original one-tab position without moving the user's mouse.
extern "C" int vh_test_close_hover(int prepare) noexcept
{
    static POINT point{};
    if (!ui.home || ui.tabs.size() != 1)
        return 0;
    if (prepare)
    {
        if (!UpdateWindow(ui.panel))
            return 0;
        for (const auto &hit : ui.hits)
            if (hit.action == CloseTab)
            {
                point = {ui.px(hit.x + hit.w / 2), ui.px(hit.y + hit.h / 2)};
                return 1;
            }
        return 0;
    }
    ui.testPointer = &point;
    const bool ok = UpdateWindow(ui.panel) && ui.hover == CloseTab && !ui.recheckPointer;
    ui.testPointer = nullptr;
    ui.changeHover(0);
    return ok;
}

// Drive real add/select/close operations on the secondary monitor. Samples
// include hit testing and GDI completion, but not compositor presentation.
extern "C" int vh_test_strip(int phase, double *times) noexcept
{
    if (phase == 0)
        ui.stopAccent(); // Finish any preceding close before testing a settled append.
    // The first two start tabs share the same controls at every supported
    // width. Check the real damage before WM_PAINT consumes it. The third
    // tab can switch a narrow window to compact controls.
    if (!ui.hover && ((phase == 1 && ui.tabs.size() == 2) ||
                      (phase == 2 && ui.stripLayout().shown == int(ui.tabs.size()))))
    {
        RECT bounds{};
        if (!GetUpdateRect(ui.panel, &bounds, FALSE) || bounds.left < ui.px(42) ||
            bounds.right > ui.px(ui.dnsLeft()))
            return 0;
        const auto strip = ui.stripLayout();
        if (phase == 1 && strip.width == float(custom::current.width) &&
            (bounds.right < ui.px(strip.end() + 30) || bounds.right > ui.px(strip.end() + 40)))
            return 0;
    }
    if (!times || !ui.home || ui.privacy() || ui.locked || ui.page || !UpdateWindow(ui.panel))
        return 0;
    if (phase == 0)
    {
        ui.testMotion = true;
        return ui.tabs.size() == 1;
    }
    if (phase == 4)
        ui.testMotion = false;
    auto &m = ui.tabMotion;
    if (!m.enabled)
        return !m.running && !m.moving;
    LARGE_INTEGER hz{};
    if (!m.moving || !m.running || !QueryPerformanceFrequency(&hz) ||
        (phase == 1 && m.opening != ui.active) ||
        (phase == 2 && (m.previous == ui.active || m.removed != -1)) ||
        (phase == 3 && (m.removed != 1 || ui.active != 1 || !m.gap.width)))
        return 0;
    const auto layout = ui.stripLayout();
    const auto start = m.start;
    float previous = 0;
    for (int frame = 1; frame <= 10; ++frame)
    {
        RECT dirty{};
        LARGE_INTEGER a{}, b{};
        QueryPerformanceCounter(&a);
        ui.advanceAccent(start + frame * m.duration / 10);
        if (!GetUpdateRect(ui.panel, &dirty, FALSE) || dirty.bottom > ui.px(43) || !UpdateWindow(ui.panel) ||
            !GdiFlush())
            return 0;
        QueryPerformanceCounter(&b);
        times[frame - 1] = 1000. * double(b.QuadPart - a.QuadPart) / double(hz.QuadPart);
        if (m.progress <= previous || (frame < 10 && !m.running))
            return 0;
        previous = m.progress;
        float end = 47;
        for (const auto &hit : ui.hits)
        {
            if (hit.action >= SelectTab && hit.action < CloseTab)
            {
                if (hit.x < end - .01f || hit.w <= 0 || hit.x + hit.w > ui.dnsLeft() ||
                    ui.hit(hit.x + 1, 20) != hit.action)
                    return 0;
                end = hit.x + hit.w;
            }
            if (hit.action >= CloseTab && hit.action < Primary && ui.hit(hit.x + hit.w / 2, 21) != hit.action)
                return 0;
        }
        const auto *selected = ui.selection();
        if (!selected)
            return 0;
        if (frame == 4 && ((phase == 1 && selected->w >= layout.width - 4) ||
                           (phase == 3 && selected->x <= 47 + layout.width)))
            return 0;
    }
    const auto *hit = ui.selection();
    return hit && !m.running && !m.moving &&
           std::abs(hit->x - (47 + (ui.active - layout.first) * layout.width)) < .01f &&
           std::abs(hit->w - (layout.width - 4)) < .01f;
}

// Exercise actual pointer handling and the projected hit map without moving
// the desktop cursor. No drag is committed to the running session here.
extern "C" int vh_test_drag() noexcept
{
    if (!linksRegistered || ui.tabs.size() != 3 || ui.groups || !UpdateWindow(ui.panel))
        return 0;
    const auto layout = ui.stripLayout();
    if (layout.shown < 3)
        return 0;
    const int x = ui.px(70), y = ui.px(20);
    ui.beginDrag(SelectTab, x, y);
    ui.moveDrag(x + 1, y);
    bool ok = ui.drag.id == ui.tabs.front().id && !ui.drag.moving;
    ui.moveDrag(x + ui.px(layout.width), y);
    RECT dirty{};
    ok = ok && ui.drag.target == ui.tabs[1].id && ui.drag.op == 3 && !ui.drag.pairing &&
         GetUpdateRect(ui.panel, &dirty, FALSE) && dirty.bottom <= ui.px(43) &&
         dirty.right <= ui.px(ui.dnsLeft());
    ui.advanceDrag(ui.drag.started + 42);
    ok = ok && UpdateWindow(ui.panel);
    const auto *source = ui.selection();
    ok = ok && source && std::abs(source->x - (47 + 2 * layout.width)) < 1.f;
    const float shift = ui.dragShift(1, layout.width);
    ok = ok && shift < 0 && (!ui.tabMotion.enabled || shift > -layout.width);
    ui.advanceDrag(ui.drag.started + 106);
    ui.armPair();
    ok = ok && ui.drag.pairing && ui.dragShift(1, layout.width) == -layout.width && UpdateWindow(ui.panel);
    ui.moveDrag(x, y);
    ok = ok && !ui.drag.pairing && !ui.drag.target;
    ui.endDrag(false);
    ok = ok && !ui.drag.id && GetCapture() != ui.panel && UpdateWindow(ui.panel);
    return ok && ui.hit(70, 20) == SelectTab;
}

// Use the idle test panel's update region, without changing its tabs.
bool selectionDamage() noexcept
{
    try
    {
        decltype(ui) sample;
        sample.root = ui.root;
        sample.panel = ui.panel;
        sample.tabs.resize(50);
        sample.home = false;
        sample.hits.push_back({50, 4, 100, 35, SelectTab});
        sample.tabs[1].flags = 1; // Sleeping alone does not change the toolbar.
        if (!sample.sameWebBar(1, false, false) || sample.sameWebBar(1, true, false) ||
            sample.sameWebBar(1, false, true) || sample.sameWebBar(-1, false, false))
            return false;
        for (int flag : {2, 4, 8, 256, 4096})
        {
            sample.tabs[1].flags = flag;
            if (sample.sameWebBar(1, false, false))
                return false;
        }
        sample.tabs[1].flags = 0;
        sample.toolsChanged = true;
        if (sample.sameWebBar(1, false, false))
            return false;
        sample.toolsChanged = false;
        sample.home = true;
        sample.testMotion = sample.tabMotion.enabled = true;
        const auto select = [&](float width, float scale, int target) {
            sample.w = width;
            sample.scale = scale;
            sample.active = 0;
            sample.hits.clear();
            const auto layout = sample.stripLayout();
            for (int i = 0; i < layout.shown; ++i)
                sample.hits.push_back({layout.left(i), 4, layout.span(i) - 4, 35, SelectTab + i});
            sample.rememberStrip(-1, -1);
            sample.active = target;
            sample.animateStrip();
            const bool moving = sample.tabMotion.moving;
            sample.stopAccent();
            return moving;
        };
        // At 1366 DIP each visible slot spans 926/11 DIP. Rounding the
        // intervening widths must not damage the other nine titles.
        if (!select(1366, 1, 1))
            return false;
        const auto end = sample.stripLayout().left(2);
        if (sample.tabMotion.right < end || sample.tabMotion.right > end + 4 ||
            !UpdateWindow(ui.panel) || !select(1720, std::min(1.f, ui.w * ui.scale / 1720), 13))
            return false;
        const auto layout = sample.stripLayout();
        const HRGN damage = CreateRectRgn(0, 0, 0, 0);
        if (!damage)
            return false;
        const auto changed = [&](int i, int y) {
            return PtInRegion(damage, sample.px(layout.left(i) + 20), sample.px(float(y)));
        };
        const bool ok = GetUpdateRgn(ui.panel, damage, FALSE) == COMPLEXREGION &&
                        changed(0, 20) && changed(13, 20) && !changed(6, 20) && changed(6, 40);
        DeleteObject(damage);
        return UpdateWindow(ui.panel) && ok;
    }
    catch (...)
    {
        return false;
    }
}

// Advance a deterministic clock without activating the secondary window.
// Exercise the real invalidation, WM_PAINT, timer cancellation and hit map.
extern "C" int vh_test_motion(double *times, double *area) noexcept
{
    RECT client{};
    LARGE_INTEGER hz{};
    if (!times || !area || !ui.home || ui.privacy() || ui.page || ui.locked ||
        !GetClientRect(ui.panel, &client) || client.right <= 0 || client.bottom <= 0 ||
        !QueryPerformanceFrequency(&hz) || !UpdateWindow(ui.panel))
        return 0;
    const auto count = ui.hits.size();
    // Drive the same timer path without waiting for foreground activation.
    ui.intro = {};
    ui.beginIntro(1000, false);
    ui.beginIntro(1001, true);
    if (ui.intro.duration || ui.intro.progress != 1.f)
        return 0;
    ui.intro = {};
    ui.beginIntro(1000, true);
    const auto duration = ui.intro.duration;
    if (!duration || ui.intro.progress != 0.f)
        return 0;
    ui.advanceIntro(1000 + duration / 2);
    RECT logo{};
    if (ui.intro.progress <= 0 || ui.intro.progress >= 1 || !GetUpdateRect(ui.panel, &logo, FALSE) ||
        logo.top <= ui.px(43) || logo.bottom >= ui.px(ui.y) || logo.right - logo.left >= client.right ||
        !UpdateWindow(ui.panel) || ui.hits.size() != count)
        return 0;
    ui.advanceIntro(1000 + duration);
    if (ui.intro.duration || ui.intro.progress != 1.f || !UpdateWindow(ui.panel))
        return 0;
    ui.advanceIntro(2000);
    if (GetUpdateRect(ui.panel, nullptr, FALSE))
        return 0;
    ui.startAccent(1000, false);
    if (ui.tabMotion.running || ui.tabMotion.progress != 1.f)
        return 0;
    *area = 0.;
    for (int pass = 0; pass < 3; ++pass)
    {
        ui.startAccent(1000, true);
        if (!ui.tabMotion.running || ui.tabMotion.progress != 0.f)
            return 0;
        for (int i = 0; i < 8; ++i)
        {
            LARGE_INTEGER start{}, end{};
            RECT bounds{};
            const float previous = ui.tabMotion.progress;
            QueryPerformanceCounter(&start);
            ui.advanceAccent(1000 + 15 * (i + 1));
            if (!GetUpdateRect(ui.panel, &bounds, FALSE) || bounds.top < ui.px(39) ||
                bounds.bottom > ui.px(43) || !UpdateWindow(ui.panel) || !GdiFlush())
                return 0;
            QueryPerformanceCounter(&end);
            if (ui.tabMotion.progress <= previous || ui.hits.size() != count)
                return 0;
            times[pass * 8 + i] = 1000. * double(end.QuadPart - start.QuadPart) / double(hz.QuadPart);
            *area = std::max(*area, double(bounds.right - bounds.left) * (bounds.bottom - bounds.top) /
                                        (double(client.right) * client.bottom));
        }
        ui.advanceAccent(1250);
        if (ui.tabMotion.running || ui.tabMotion.progress != 1.f || GetUpdateRect(ui.panel, nullptr, FALSE))
            return 0;
    }
    // The selected tab is already highlighted. Its close button still
    // changes on hover, even with animations disabled or no foreground.
    if (!ui.selection())
        return 0;
    ui.changeHover(SelectTab + ui.active);
    const bool quiet = ui.hover == SelectTab + ui.active && !ui.hoverStart;
    ui.changeHover(0);
    if (!quiet || GetUpdateRect(ui.panel, nullptr, FALSE))
        return 0;
    ui.changeHover(CloseTab + ui.active);
    const bool closeDirty = GetUpdateRect(ui.panel, nullptr, FALSE) != FALSE;
    ui.changeHover(0);
    if (!closeDirty || !UpdateWindow(ui.panel))
        return 0;
    ui.startAccent(2000, true);
    ui.stopAccent();
    return !ui.tabMotion.running && ui.tabMotion.progress == 1.f && UpdateWindow(ui.panel) &&
           selectionDamage();
}

// Measure the real WM_PAINT handler on the test window without cursor input.
// Time ends at GdiFlush, before presentation by the desktop compositor.
// The reference and the candidate render only our own start page off screen.
// GDI may set the unused alpha byte differently on a screen-to-DIB copy.
bool sameHomePixels(const RECT &client) noexcept
{
    try
    {
        art::FrameBuffer full(nullptr, client.right, client.bottom, true);
        art::FrameBuffer tiled(nullptr, client.right, client.bottom, true);
        if (!full || !tiled)
            return false;
        ui.backdrop(full.pixels, client);
        {
            Canvas canvas(full.dc, ui.scale);
            ui.paint(canvas, true);
        }
        if (!paintHomeBands(tiled.dc, client) || !GdiFlush())
            return false;
        const auto *reference = static_cast<const art::C *>(full.pixels);
        const auto *result = static_cast<const art::C *>(tiled.pixels);
        const auto count = std::size_t(client.right) * client.bottom;
        const auto same = [](auto a, auto b) { return ((a ^ b) & 0xffffff) == 0; };
        if (!std::equal(reference, reference + count, result, same))
            return false;
        const RECT strip{0, 0, client.right, ui.px(43)};
        const RECT tabs{ui.px(42), 0, ui.px(ui.dnsLeft()), strip.bottom};
        for (const auto &area : {strip, tabs})
        {
            if (area.bottom > client.bottom ||
                !PatBlt(tiled.dc, area.left, 0, area.right - area.left, area.bottom, BLACKNESS) ||
                !paintStrip(tiled.dc, area) || !GdiFlush())
                return false;
            if (!std::equal(reference, reference + count, result, same))
                return false;
        }
        // Erase two separated bands, leaving the search area untouched.
        // The split repaint must replace both without disturbing the gap.
        const RECT pair{0, 0, client.right, std::min(client.bottom, LONG(ui.px(ui.y + 171)))};
        if (IntersectClipRect(tiled.dc, 0, 0, pair.right, pair.bottom) <= NULLREGION ||
            ExcludeClipRect(tiled.dc, 0, strip.bottom, client.right, ui.px(ui.y + 62)) != COMPLEXREGION ||
            !PatBlt(tiled.dc, 0, 0, pair.right, pair.bottom, BLACKNESS) ||
            !paintSeparateTargets(tiled.dc, pair) || !GdiFlush())
            return false;
        return std::equal(reference, reference + count, result, same);
    }
    catch (...)
    {
        return false;
    }
}
// Exercise the real empty EDIT on the common test page. The synthetic focus
// messages stay in this window and never move the user's keyboard focus.
bool cleanSearchField() noexcept
{
    RECT r{};
    if (ui.guarded || !IsWindowVisible(ui.edit) || GetWindowTextLength(ui.edit) ||
        !GetClientRect(ui.edit, &r) || r.right <= ui.px(32) || !r.bottom)
        return false;
    const int x = ui.px(32); // Leave the test character and caret out of the sample.
    const int width = r.right - x;
    art::FrameBuffer frame(nullptr, width, r.bottom, true);
    if (!frame)
        return false;
    const auto check = [&](bool hint) {
        if (!UpdateWindow(ui.edit))
            return false;
        HDC dc = GetDC(ui.edit);
        if (!dc)
            return false;
        const bool copied = BitBlt(frame.dc, 0, 0, width, r.bottom, dc, x, 0, SRCCOPY) && GdiFlush();
        ReleaseDC(ui.edit, dc);
        const auto *pixels = static_cast<const art::C *>(frame.pixels);
        return copied && std::any_of(pixels, pixels + size_t(width) * r.bottom, [](art::C pixel) {
                             return ((pixel ^ art::field) & 0xffffff) != 0;
                         }) == hint;
    };
    if (!InvalidateRect(ui.edit, nullptr, TRUE) || !check(true))
        return false;
    SendMessage(ui.edit, WM_SETFOCUS, 0, 0);
    const bool empty = check(false);
    ui.changeHover(0);
    const bool ready = UpdateWindow(ui.panel) != FALSE;
    ui.changeHover(Address);
    ui.changeHover(0);
    const bool quiet = ready && !GetUpdateRect(ui.panel, nullptr, FALSE);
    SendMessage(ui.edit, WM_CHAR, L'a', 1);
    const bool typed = GetWindowTextLength(ui.edit) == 1 && check(false);
    SendMessage(ui.edit, WM_CHAR, VK_BACK, 1);
    const bool erased = !GetWindowTextLength(ui.edit) && check(false);
    SendMessage(ui.edit, WM_KILLFOCUS, 0, 0);
    const bool restored = check(true);
    SendMessage(ui.edit, WM_SETFOCUS, 0, 0);
    const bool reacquired = check(false);
    SendMessage(ui.edit, WM_KILLFOCUS, 0, 0);
    SendMessage(ui.edit, EM_EMPTYUNDOBUFFER, 0, 0);
    return check(true) && empty && quiet && typed && erased && restored && reacquired;
}

// Compare the actual uncovered strip, not a freshly rendered screenshot of the UI.
bool cleanSheetFootprint() noexcept
{
    const auto before = ui.dnsWindows;
    ui.page = 5;
    ui.dnsWindows = true;
    ui.placeSheet();
    UpdateWindow(ui.sheet);
    const int x = ui.px(ui.sheetLeft + 18), y = ui.px(ui.sheetTop + ui.sheetHeight - 15);
    const auto sample = [&] {
        HDC dc = GetDC(ui.panel);
        if (!dc)
            return COLORREF(CLR_INVALID);
        const auto pixel = GetPixel(dc, x, y);
        ReleaseDC(ui.panel, dc);
        return pixel;
    };
    const COLORREF covered = sample();
    ui.dnsWindows = false;
    ui.placeSheet();
    UpdateWindow(ui.panel);
    UpdateWindow(ui.sheet);
    const COLORREF exposed = sample();
    ui.page = 0;
    ui.dnsWindows = before;
    ui.placeSheet();
    UpdateWindow(ui.panel);
    const COLORREF dismissed = sample();
    ui.redraw();
    UpdateWindow(ui.panel);
    const COLORREF reference = sample();
    return reference != CLR_INVALID && covered != reference && dismissed == reference && exposed == reference;
}

extern "C" int vh_test_paint(double *timings, int count, double *area, size_t *bytes) noexcept
{
    if (!ui.home || ui.privacy() || ui.page || ui.locked || !timings || !area || !bytes || count <= 0)
        return 0;
    int previous = Address;
    for (int next : {Google, Youtube, Github, NewReader, Favorites, HomeTabs, Customize, PrivacyInfo, Address})
    {
        if (ui.startFocus(previous, false) != next || ui.startFocus(next, true) != previous)
            return 0;
        previous = next;
    }
    RECT client{};
    LARGE_INTEGER hz{};
    if (!GetClientRect(ui.panel, &client) || !client.right || !client.bottom ||
        !QueryPerformanceFrequency(&hz))
        return 0;
    ui.changeHover(0);
    if (!cleanSearchField() || !cleanSheetFootprint() || !sameHomePixels(client))
        return 0;
    const size_t stride = std::size_t(client.right) * sizeof(art::C);
    bytes[0] = stride * client.bottom;
    bytes[1] = stride * std::min(client.bottom, homeRows());
    if (client.bottom >= ui.px(560) && bytes[1] > bytes[0] / 3)
        return 0;
    ui.redraw();
    if (!UpdateWindow(ui.panel) || !GdiFlush())
        return 0;
    *area = 0;
    for (int pass = 0; pass < 3; ++pass)
    {
        for (int i = 0; i < count; ++i)
        {
            const int action = pass == 1 ? Google + i % 3 : i % 2 ? Dns : Downloads;
            const auto hit = std::find_if(ui.hits.begin(), ui.hits.end(),
                                          [action](const Hit &r) { return r.action == action; });
            if (hit == ui.hits.end() || ui.hit(hit->x + hit->w / 2, hit->y + hit->h / 2) != action)
                return 0;
            LARGE_INTEGER start{}, end{};
            RECT bounds{};
            QueryPerformanceCounter(&start);
            if (pass == 0)
                ui.redraw();
            else
                ui.changeHover(action);
            if (!GetUpdateRect(ui.panel, &bounds, FALSE) || !UpdateWindow(ui.panel) || !GdiFlush())
                return 0;
            QueryPerformanceCounter(&end);
            timings[pass * count + i] = 1000. * double(end.QuadPart - start.QuadPart) / double(hz.QuadPart);
            if (pass == 1)
                *area = std::max(*area, double(bounds.right - bounds.left) * (bounds.bottom - bounds.top) /
                                            (double(client.right) * client.bottom));
        }
        ui.changeHover(0);
        if (!UpdateWindow(ui.panel))
            return 0;
    }
    return 1;
}

// Exercise the same owner-draw messages as Windows without opening a
// modal popup on the user's input queue. Only our own menu is rendered.
namespace
{
bool drawMenuFrame(popup::Popup &menu, HDC dc, int width, int height)
{
    if (popup::live || !menu.populate() || !menu.brush)
        return false;
    struct Scope
    {
        ~Scope()
        {
            popup::live = nullptr;
        }
    } scope;
    popup::live = &menu;
    if (menu.rows.front().action == Normal)
    {
        // Check both the first match and cycling through duplicate initials.
        // Only the preview menu is highlighted. No command may execute.
        auto selects = [&](wchar_t letter, int action, bool highlight) {
            auto hit = SendMessage(ui.root, WM_MENUCHAR, MAKEWPARAM(letter, MF_POPUP),
                                   reinterpret_cast<LPARAM>(menu.handle));
            if (HIWORD(hit) != MNC_SELECT || LOWORD(hit) >= menu.rows.size() ||
                menu.rows[LOWORD(hit)].action != action)
                return false;
            if (!highlight)
                return true;
            MENUITEMINFO info{sizeof(info)};
            info.fMask = MIIM_STATE;
            info.fState = MFS_HILITE;
            return SetMenuItemInfo(menu.handle, LOWORD(hit), TRUE, &info) != FALSE;
        };
        const bool hasSiteData = std::any_of(menu.rows.begin(), menu.rows.end(),
                                             [](const auto &row) { return row.action == SiteControls; });
        if (!selects(L'n', Normal, false) || !selects(L'F', Favorites, true) ||
            !selects(L'f', Close, false) || (hasSiteData && !selects(L'D', SiteControls, true)) ||
            !selects(L'd', Downloads, false) || !selects(L'v', SiteAppearance, false))
            return false;
    }
    if (menu.rows.front().tab())
    {
        // Search the menu labels only, keeping prefix and number precedence.
        popup::Popup sample({{{}, SelectTab + 10, L"Março  ·  Revisão de orçamento 10/12"},
                             {{}, SelectTab + 11, L"Orçamento anual"},
                             {{}, SelectTab + 12, L"Cafe\u0301 da manhã"}});
        if (sample.selectMatch(L"orcamento  MARCO") != MAKELRESULT(0, MNC_SELECT) ||
            sample.selectMatch(L"Orça") != MAKELRESULT(1, MNC_SELECT) ||
            sample.selectMatch(L"12") != MAKELRESULT(1, MNC_SELECT) ||
            sample.selectMatch(L"10") != MNC_IGNORE ||
            sample.selectMatch(L"MANHA cafe") != MAKELRESULT(2, MNC_SELECT) ||
            sample.selectMatch(L"anual marco") != MNC_IGNORE || sample.selectMatch(L"  ") != MNC_IGNORE)
            return false;
        const auto key = [&](wchar_t ch) {
            return SendMessage(ui.root, WM_MENUCHAR, MAKEWPARAM(ch, MF_POPUP),
                               reinterpret_cast<LPARAM>(menu.handle));
        };
        for (size_t i : {size_t(0), menu.rows.size() - 1})
        {
            const auto number = std::to_wstring(menu.rows[i].action - SelectTab + 1);
            LRESULT selected = 0;
            for (const auto digit : number)
                selected = key(digit);
            if (HIWORD(selected) != MNC_SELECT || LOWORD(selected) != i)
                return false;
            for (size_t j = 0; j < number.size(); ++j)
                key(L'\b');
        }
    }
    int top = 0;
    UINT index = 0;
    for (const auto &row : menu.rows)
    {
        MENUITEMINFO info{sizeof(info)};
        info.fMask = MIIM_DATA | MIIM_ID | MIIM_FTYPE | MIIM_SUBMENU;
        if (!GetMenuItemInfo(menu.handle, index++, TRUE, &info) || !(info.fType & MFT_OWNERDRAW) ||
            menu.lookup(info.dwItemData) != &row ||
            (row.action == ArrangeTab
                 ? !info.hSubMenu || !menu.find(info.hSubMenu) || GetMenuItemCount(info.hSubMenu) < 1
                 : info.wID != static_cast<UINT>(row.action)) ||
            row.name.dwMSAASignature != MSAA_MENU_SIG || !row.name.cchWText ||
            std::wstring_view(row.name.pszWText, row.name.cchWText) != row.spoken)
            return false;
        MEASUREITEMSTRUCT size{};
        size.CtlType = ODT_MENU;
        size.itemID = info.wID;
        size.itemData = info.dwItemData;
        if (!SendMessage(ui.root, WM_MEASUREITEM, 0, reinterpret_cast<LPARAM>(&size)) ||
            size.itemWidth != static_cast<UINT>(width) || !size.itemHeight)
            return false;
        DRAWITEMSTRUCT draw{};
        draw.CtlType = ODT_MENU;
        draw.itemID = info.wID;
        draw.itemData = info.dwItemData;
        draw.hDC = dc;
        draw.itemAction = ODA_DRAWENTIRE;
        draw.itemState = row.checked ? ODS_CHECKED : 0;
        draw.rcItem = {0, top, width, top + static_cast<int>(size.itemHeight)};
        if (!SendMessage(ui.root, WM_DRAWITEM, 0, reinterpret_cast<LPARAM>(&draw)))
            return false;
        top = draw.rcItem.bottom;
    }
    return top == height;
}
} // namespace

// Draw our own toolbar and compose the WebView2 preview in memory, even when hidden.
extern "C" int vh_jpeg(IStream *page, unsigned char *out, int capacity, int *width, int *height, int preview,
                       int preference) noexcept
{
    try
    {
        using namespace Gdiplus;
        int w = ui.px(ui.w), h = ui.px(ui.h);
        const int top = ui.px(ui.barHeight());
        if (ui.guarded || ui.privacy() || ui.locked || w <= 0 || h <= top ||
            (!preview && ui.full() != (page == nullptr)))
            return -1;
        popup::Rows entries;
        if (preview)
        {
            entries = popup::build(preview, popup::readingChoice(preference));
            if (preview == ListTabs && !entries.empty())
            {
                // Native menus scroll. Bound the preview to the viewport
                // around the selected row while retaining the real indices.
                int row = ui.px(entries.front().height());
                if (row <= 0 || static_cast<size_t>(ui.active) >= entries.size())
                    return -1;
                int count = static_cast<int>(entries.size());
                int shown = std::clamp(std::min(3072, h - ui.px(43)) / row, 1, count);
                int first = std::clamp(ui.active - shown / 2, 0, count - shown);
                entries.erase(entries.begin(), entries.begin() + first);
                entries.resize(shown);
            }
            w = ui.px(popup::widthFor(preview));
            h = 0;
            for (const auto &row : entries)
                h += ui.px(row.height());
        }
        if (w > 4096 || h > 3072)
            return -1;
        art::FrameBuffer f(nullptr, w, h, true);
        if (!f)
            return -1;
        if (preview)
        {
            popup::Popup list(std::move(entries), preview);
            if (!drawMenuFrame(list, f.dc, w, h))
                return -1;
        }
        else
        {
            ui.backdrop(f.pixels, RECT{0, 0, w, h});
            art::Canvas c(f.dc, ui.scale);
            ui.paint(c, true);
            std::array<wchar_t, 512> address{};
            GetWindowText(ui.edit, address.data(), static_cast<int>(address.size()));
            if (ui.page != 3 && !ui.appBar() && (address[0] || ui.focusedField != ui.edit))
                c.label(address[0]    ? address.data()
                        : ui.reader() ? L"Digite ou cole o endereço do artigo"
                                      : L"Pesquisar no Google ou digitar endereço",
                        ui.x + (ui.home ? 49.f : 40.f), ui.y, ui.editWidth(), ui.home ? 56.f : addressH, 14,
                        address[0] ? art::white : art::muted, false, false);
            if (page)
            {
                if (FAILED(page->Seek({}, STREAM_SEEK_SET, nullptr)))
                    return -1;
                Bitmap content(page);
                c.g.ResetTransform();
                if (content.GetLastStatus() != Ok || c.g.DrawImage(&content, 0, top, w, h - top) != Ok)
                    return -1;
            }
        }
        if (!preview)
            ui.drawReader(f.dc);
        if (!preview && ui.floating())
        {
            art::Canvas c(f.dc, ui.scale, -ui.px(ui.sheetLeft), -ui.px(ui.sheetTop));
            c.g.SetClip(Gdiplus::RectF(0, 0, ui.sheetWidth, ui.sheetHeight));
            ui.drawSheet(c);
        }
        if (!GdiFlush() || SelectObject(f.dc, f.old) != f.bitmap)
            return -1;
        f.old = nullptr;
        // The top-down DIB owns this storage for the lifetime of the encoder.
        Bitmap frame(w, h, 4 * w, PixelFormat32bppRGB, static_cast<BYTE *>(f.pixels));
        if (frame.GetLastStatus() != Ok)
            return -1;
        Microsoft::WRL::ComPtr<IStream> stream;
        if (FAILED(CreateStreamOnHGlobal(nullptr, TRUE, &stream)))
            return -1;
        // GDI+ built-in JPEG encoder.
        constexpr CLSID jpeg{0x557cf401, 0x1a04, 0x11d3, {0x9a, 0x73, 0x00, 0x00, 0xf8, 0x1e, 0xf3, 0x2e}};
        if (frame.Save(stream.Get(), &jpeg) != Ok)
            return -1;
        STATSTG stat{};
        if (FAILED(stream->Stat(&stat, STATFLAG_NONAME)) ||
            stat.cbSize.QuadPart > static_cast<ULONG>(capacity))
            return -1;
        ULONG bytes{};
        if (FAILED(stream->Seek({}, STREAM_SEEK_SET, nullptr)) ||
            stream->Read(out, stat.cbSize.LowPart, &bytes) != S_OK || bytes != stat.cbSize.LowPart)
            return -1;
        *width = w;
        *height = h;
        return static_cast<int>(bytes);
    }
    catch (...)
    {
        return -1;
    }
}

namespace
{
struct Movie
{
    PAVIFILE file{};
    PAVISTREAM video{};
    LONG frames{};
    int width{}, height{};
    Movie()
    {
        AVIFileInit();
    }
    ~Movie()
    {
        if (video)
            AVIStreamRelease(video);
        if (file)
            AVIFileRelease(file);
        AVIFileExit();
    }
};
} // namespace
// AVI handles live on the protocol thread only.
extern "C" Movie *vh_movie(const wchar_t *path, int width, int height, int fps) noexcept
{
    try
    {
        auto m = std::make_unique<Movie>();
        if (FAILED(AVIFileOpen(&m->file, path, OF_WRITE | OF_CREATE, nullptr)))
            return nullptr;
        AVISTREAMINFO desc{};
        desc.fccType = streamtypeVIDEO;
        desc.fccHandler = mmioFOURCC('M', 'J', 'P', 'G');
        desc.dwScale = 1;
        desc.dwRate = fps;
        desc.rcFrame = {0, 0, width, height};
        if (FAILED(AVIFileCreateStream(m->file, &m->video, &desc)))
            return nullptr;
        BITMAPINFOHEADER format{};
        format.biSize = sizeof(format);
        format.biWidth = width;
        format.biHeight = height;
        format.biPlanes = 1;
        format.biBitCount = 24;
        format.biCompression = desc.fccHandler;
        format.biSizeImage = width * height * 3;
        if (FAILED(AVIStreamSetFormat(m->video, 0, &format, sizeof(format))))
            return nullptr;
        m->width = width;
        m->height = height;
        return m.release();
    }
    catch (...)
    {
        return nullptr;
    }
}
extern "C" int vh_append(Movie *owner, unsigned char *data, int count, int width, int height) noexcept
{
    if (width != owner->width || height != owner->height)
        return 0;
    if (FAILED(AVIStreamWrite(owner->video, owner->frames, 1, data, count, AVIIF_KEYFRAME, nullptr, nullptr)))
        return 0;
    ++owner->frames;
    return 1;
}
extern "C" void vh_finish(Movie *owner) noexcept
{
    std::unique_ptr<Movie> movie(owner);
}
