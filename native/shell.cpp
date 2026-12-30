#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#define UNICODE
#define _UNICODE
#include <windows.h>
#include <windowsx.h>
#include <psapi.h>
#include <objidl.h>
#include <ole2.h>
#include <commdlg.h>
#include <wincodec.h>
#include <wrl/client.h>
#ifdef VH_DEV
#include <shlobj.h>
#endif
#include <commctrl.h>
#include <oleacc.h>
#include <dwmapi.h>
#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <type_traits>
#include <utility>
#include <vector>
#include "paint.hpp"
#include "horizon.hpp"

extern "C" void vh_action(int action) noexcept;
extern "C" void vh_arrange(std::uint64_t source, std::uint64_t target, int operation) noexcept;
extern "C" int vh_drop_link(std::uint64_t tab, int privacy, const wchar_t *link, std::size_t len) noexcept;
extern "C" void vh_download_action(std::uint64_t id, int primary) noexcept;
struct StripLayout
{
    std::int32_t first, shown;
    float width;
};
static_assert(sizeof(StripLayout) == 12 && alignof(StripLayout) == 4 && std::is_trivial_v<StripLayout>);
extern "C" StripLayout vh_strip_layout(float room, int count, int active) noexcept;
extern "C" float vh_ease(std::uint64_t elapsed, std::uint32_t duration) noexcept;
extern "C" int vh_reader_paint(HDC dc, int width, int top, int bottom, float scale) noexcept;
struct ReaderInput
{
    std::int32_t flags, top, bottom, footer;
};
static_assert(sizeof(ReaderInput) == 16 && std::is_trivial_v<ReaderInput>);
extern "C" ReaderInput vh_reader_input(int event, int a, int b) noexcept;
namespace
{
using art::Canvas;
#include "style.hpp"
enum Action
{
    New = 1,
    Close,
    Back,
    Forward,
    Reload,
    Address,
    Submit,
    Protect,
    Next,
    Prev,
    Cancel,
    Stop,
    Menu,
    Activity,
    Economy,
    Adaptive,
    Fast,
    Google,
    Youtube,
    Github,
    FocusRoot = 21,
    Private = 22,
    Normal,
    Downloads,
    Protection,
    UpdateLists,
    Toggle,
    ClearDownloads,
    Unlock,
    ConfirmFile = 30,
    ToDownloads,
    ToDocuments,
    ToDesktop,
    PrivacyInfo = 34,
    PrivacyStatement,
    RestoreUrl,
    Destination,
    NewReader = 38,
    Alternate = 39,
    Dns = 40,
    DnsApp,
    DnsWindows,
    DnsDefault,
    DnsGoogle,
    DnsCloudflare,
    DnsSecurity,
    DnsConfirm,
    DnsCancel,
    DnsRefresh,
    Defer = 50,
    PrepareLists,
    ListTabs,
    PowerMode,
    PreferReading,
    LastTab,
    InstallSite,
    ExpandSite,
    DismissSheet = 59,
    ToggleMotion,
    Settings,
    PrivateStrict,
    PrivateBalanced,
    PrivateCompatible,
    ResetZoom,
    RestoreTabs,
    ReopenTab,
    Organize = 68,
    MoveLeft,
    MoveRight,
    NewGroup,
    EditGroup,
    LeaveGroup,
    BreakGroup,
    FoldGroup,
    AddInGroup,
    AddAdjacent,
    MoveFirst,
    MoveLast,
    GroupLeft = 81,
    GroupRight,
    SiteControls = 83,
    Vpn = 84,
    Bookmark = 85,
    Favorites = 86,
    Snapshot = 87,
    Extensions = 88,
    PrintPage = 89,
    TorTab = 90,
    ReleaseMemory = 91,
    ToggleTabSound = 92,
    FocusTabSound = 93,
    DuplicateTab = 94,
    ReleaseGroup = 95,
    PinTab = 96,
    SaveTab = 97,
    SplitTab = 98,
    TabVolume = 99,
    GameMode = 100,
    WorkMode = 101,
    ArrangeTab = 102, // Local submenu, never dispatched to Rust.
    Customize = 103,
    UpdateOnExit = 104,
    CheckUpdate = 105,
    VectraSecurity = 106,
    HomeTabs, // Separate focus and repaint target for the home shortcut.
    SiteAppearance = 108,
    GroupHeader = 700,
    SelectTab = 1000,
    CloseTab = 2000,
    Primary = 3000,
    Secondary = 4000,
    TabMenu = 5000,
    GroupMenu = 5200,
    JoinGroup = 6000
};
// Shared with tab_flags in src/native.rs. Audio never changes strip geometry.
constexpr int playingSound = 512, mutedSound = 1024, focusedSound = 32768, suppressedSound = 65536;
constexpr int soundFlags = playingSound | mutedSound | focusedSound | suppressedSound;
constexpr int hasSoundControl = 1 << 17;
constexpr int pinnedTab = 1 << 19, splitTab = 1 << 20, gameTab = 1 << 21;
using IconPixels = std::array<std::uint32_t, 20 * 20>;
struct Span
{
    float x{}, width{};
    float end() const
    {
        return x + width;
    }
};
// A projected slot may be a normal tab, a group header, or a pinned icon.
// src/tabs.rs keeps pinned tabs in an ungrouped prefix. Use the same
// boundary for painting, animation, menu choices and drag targets.
struct Strip : StripLayout
{
    static constexpr float pinnedWidth = 42;
    int pinCount;
    float span(int slot, int count = 1) const
    {
        const int fixed = std::min(pinCount, slot + count) - std::min(pinCount, slot);
        return (count - fixed) * width + fixed * pinnedWidth;
    }
    float left(int slot) const
    {
        return 47 + span(first, slot - first);
    }
    float end() const
    {
        return left(first + shown);
    }
};
constexpr std::array<art::C, 6> groupColors{0xff96c5ff, 0xffc3a6ff, 0xff77e3c4,
                                            0xffffc37d, 0xffffa2bf, 0xffa2dae8};
struct GroupInfo
{
    int id, color;
    bool collapsed;
    std::wstring name;
};
struct Tab
{
    std::wstring title;
    int flags{};
    std::uint64_t id{};
    std::unique_ptr<GroupInfo> group;
    std::unique_ptr<IconPixels> icon;
    Span origin;
};
struct DownloadRow
{
    std::uint64_t id;
    const wchar_t *name, *detail, *primary, *secondary;
    int progress, flags;
};
struct Download
{
    std::uint64_t id;
    std::wstring name, detail, primary, secondary;
    int progress;
    bool pending, risky;
};
struct Hit
{
    float x, y, w, h;
    int action;
    std::uint64_t id{};
};
#include "frame.hpp"
constexpr int header = 82;
constexpr float addressY = 45, addressH = 31, navigationY = addressY + addressH / 2;
constexpr int readingTop = 136;
constexpr std::array modes{L"Economia", L"Adaptativo", L"Desempenho"};
constexpr std::array sites{L"Google", L"YouTube", L"GitHub", L"Leitura"};
constexpr std::array links{Google, Youtube, Github, NewReader};
constexpr UINT_PTR accentTimer = 0x5648;
constexpr UINT_PTR sheetTimer = 0x5649;
constexpr UINT_PTR hoverTimer = 0x564a;
constexpr UINT_PTR dragTimer = 0x564b;
constexpr UINT_PTR pairTimer = 0x564c;
constexpr UINT_PTR introTimer = 0x564d;
constexpr LONG stripSlice = 448;

bool motionAllowed() noexcept
{
    HIGHCONTRAST contrast{sizeof(contrast)};
    return SystemParametersInfo(SPI_GETHIGHCONTRAST, sizeof(contrast), &contrast, 0) &&
           !(contrast.dwFlags & HCF_HIGHCONTRASTON);
}

// A single shell owned by the UI thread. No borrowed Rust pointers survive a call.
struct Shell
{
    HWND root{}, panel{}, edit{}, destination{}, sheet{}, focusedField{};
    WindowRail rail;
    float toolEdge() const { return w - (rail.enabled ? WindowRail::reserve : 0.f); }
    int frameHit(LPARAM lp) const
    {
        POINT p{GET_X_LPARAM(lp), GET_Y_LPARAM(lp)};
        if (!rail.enabled || !ScreenToClient(root, &p) || p.y < 0 || p.y >= px(43) || scale <= 0)
            return HTCLIENT;
        const float a = p.x / scale, b = p.y / scale;
        if (const auto button = WindowRail::button(a, b, w))
            return button;
        // No tab, toolbar button or link ever doubles as a drag surface.
        return (locked || (!floating() && !hit(a, b))) ? HTCAPTION : HTCLIENT;
    }
    std::vector<Hit> sheetHits;
    float sheetWidth{}, sheetHeight{}, sheetLeft{}, sheetTop{}, sheetScale{};
    ULONGLONG revealStart{};
    bool reveal{}, recheckPointer{};
    bool floating() const
    {
        return page != 0 && page != 3 && !locked;
    }
    int privateLevel{1};
    bool compatible() const
    {
        return privacy() && privateLevel == 2;
    }
    bool balanced() const
    {
        return privacy() && privateLevel == 1;
    }
    bool bookButton() const
    {
        return !home && active >= 0 && active < static_cast<int>(tabs.size()) && !privacy() &&
               !interrupted() && (reader() || readable);
    }
    bool placeSheet();
    void drawSheet(Canvas &c);
    void stopReveal();
    void advanceReveal();
    float fileY() const
    {
        return (h < 580 ? 57.f : 82.f) + 181;
    }
    HBRUSH brush{};
    HFONT font{};
    ULONG_PTR token{};
    std::vector<Tab> tabs;
    // Only grouped windows need a projection. Negative entries are headers,
    // other entries are real indices into tabs (including the overflow menu).
    struct Projection
    {
        std::array<int, 256> items{};
        std::array<int, 128> positions{}, counts{};
        int length{};
    };
    std::unique_ptr<Projection> groups;
    int pinCount{};
    bool orderDirty{}, stripChanged{}, toolsChanged{}, linkOver{}, appendOnly{};
    void project();
    int slots() const
    {
        return groups ? groups->length : int(tabs.size());
    }
    struct Drag
    {
        std::uint64_t id{}, target{};
        int x{}, y{}, thresholdX{}, thresholdY{}, op{};
        bool block{}, moving{};
        int slot{}, count{1};
        float dx{}, slide{}, from{}, to{};
        ULONGLONG started{};
        std::uint64_t candidate{};
        int holdX{};
        bool pairing{};
    } drag;
    struct Landing
    {
        std::uint64_t id{};
        float left{}, delta{};
        ULONGLONG start{};
    } landing;
    void advanceDrag(ULONGLONG now);
    void stopLanding();
    float dragShift(int slot, float distance) const;
    void armPair();
    void endDrag(bool commit);
    void moveDrag(int x, int y);
    void beginDrag(int action, int x, int y);
    void tabMenuAt(float x, float y);
    void drawGroup(Canvas &c, int i, float tx, float tw);
    std::vector<Hit> hits;
    std::vector<Download> rows;
    std::wstring listStatus;
    std::wstring dnsStatus, dnsDetails;
    int dnsSelected{}, dnsConfirmation{-1};
    bool dnsWindows{}, dnsEnabled{}, dnsWaiting{};
    int active{}, mode{}, hover{}, page{}, scroll{}, keyFocus{}, pressed{};
    enum class Layout
    {
        Other,
        Web,
        Site,
        Start,
        PrivateStart,
        ReaderStart
    };
    Layout lastLayout{};
    int lastPrivateRoute{};
    struct
    {
        ULONGLONG start{};
        float progress{1.f};
        bool running{}, enabled{}, requested{true};
        bool pending{}, moving{};
        int previous{-1}, removed{-1}, opening{-1};
        Span gap, stationary;
        float oldEnd{}, accentFrom{}, left{}, right{};
        unsigned duration{120};
    } tabMotion;
    struct
    {
        ULONGLONG start{};
        unsigned duration{};
        float progress{1.f};
        bool pending{true};
    } intro;
#ifdef VH_DEV
    double readerPixels{};
    bool testMotion{};
    const POINT *testPointer{};
#endif
    std::uint64_t pressedId{};
    unsigned blocked{}, downloads{};
    bool paused{}, guarded{}, locked{}, editing{}, pending{}, addressFailed{}, readable{};
    bool vpn() const
    {
        return active >= 0 && active < static_cast<int>(tabs.size()) && (tabs[active].flags & 4096);
    }
    int torStatus() const
    {
        return vpn() ? ((tabs[active].flags >> 13) & 3) : 0;
    }
    bool privacy() const
    {
        return active >= 0 && active < static_cast<int>(tabs.size()) && (tabs[active].flags & 4);
    }
    bool showSound(int i) const
    {
        const int flags = tabs[i].flags;
        // Mix::Quiet also applies to unloaded tabs, where there is no player.
        return !locked && !(flags & 4) && (flags & hasSoundControl) && (flags & soundFlags);
    }
    bool full() const
    {
        return home || page == 3 || locked || reader() || interrupted();
    }
    bool interrupted() const
    {
        return active >= 0 && active < static_cast<int>(tabs.size()) && (tabs[active].flags & 256);
    }
    bool reader() const
    {
        return active >= 0 && active < static_cast<int>(tabs.size()) && (tabs[active].flags & 8);
    }
    bool autoReader() const
    {
        return reader() && (tabs[active].flags & 32);
    }
    bool reading() const
    {
        return reader() && !home && page != 3 && !locked && !privacy();
    }
    void drawReader(HDC dc) const
    {
        if (reading() && !loading && vh_reader_paint(dc, px(w), px(readingTop), px(h), scale) < 0)
        {
            Canvas c(dc, scale);
            c.label(L"Falha ao exibir o texto. Use F9 para abrir o site completo.", 0, readingTop + 30, w, 32,
                    15, art::muted);
        }
    }
    int readInput(int event, int a, int b) const
    {
        if (!reading() || loading || page)
            return 0;
        const auto result = vh_reader_input(event, a, b);
        if (result.flags & 2)
        {
            RECT body{0, px(readingTop), px(w), px(h)};
            if (body.top <= result.top && result.top < result.bottom && result.bottom <= result.footer &&
                result.footer < body.bottom)
            {
                const RECT status{0, result.footer, body.right, body.bottom};
                InvalidateRect(panel, &status, FALSE);
                body.top = result.top;
                body.bottom = result.bottom;
            }
            InvalidateRect(panel, &body, FALSE);
        }
        return result.flags;
    }
    void drawBand(HDC target, const RECT &part)
    {
        const int cols = part.right - part.left, rowsHigh = part.bottom - part.top;
        if (cols <= 0 || rowsHigh <= 0)
            return;
        art::FrameBuffer frame(target, cols, rowsHigh, true);
#ifdef VH_DEV
        readerPixels += double(cols) * rowsHigh;
#endif
        // GDI uses client coordinates for clipping, text and link hit boxes.
        const bool buffered = frame && SetViewportOrgEx(frame.dc, -part.left, -part.top, nullptr);
        const auto draw = [&](HDC dc) {
            SetDCBrushColor(dc, RGB(14, 19, 32));
            FillRect(dc, &part, static_cast<HBRUSH>(GetStockObject(DC_BRUSH)));
            drawReader(dc);
        };
        if (buffered)
        {
            draw(frame.dc);
            if (BitBlt(target, part.left, part.top, cols, rowsHigh, frame.dc, part.left, part.top, SRCCOPY))
                return;
        }
        draw(target);
    }
    void drawArticle(HDC dc, const RECT &r)
    {
        const int footer = px(h) - px(31);
        // A link near the top and its address at the bottom are disjoint.
        // Query the actual invalid region so we also handle coalesced scrolls.
        if (r.top < footer && footer < r.bottom)
        {
            if (const int saved = SaveDC(dc))
            {
                RECT line{};
                const bool split = IntersectClipRect(dc, r.left, r.top, r.right, footer) > NULLREGION &&
                                   GetClipBox(dc, &line) > NULLREGION && line.bottom + px(36) < footer;
                if (RestoreDC(dc, saved) && split)
                {
                    drawBand(dc, line);
                    drawBand(dc, RECT{r.left, footer, r.right, r.bottom});
                    return;
                }
            }
        }
        drawBand(dc, r);
    }
    void panels(Canvas &c);
    void startPage(Canvas &c, bool draw);
    void startNotice(Canvas &c) const;
    void dnsPanel(Canvas &c);
    void chip(Canvas &c, float x, float y, float width, const wchar_t *text, int action, bool accent = false,
              std::uint64_t id = 0);
    void activate(int action);
    int maxScroll() const;
    void step(int delta);
    void cycle(bool previous);
    std::uint64_t target(int action) const
    {
        for (const auto &r : floating() ? sheetHits : hits)
            if (r.action == action)
                return r.id;
        return 0;
    }
    float w{}, h{}, scale{1}, x{}, y{}, width{};
    bool home{true}, loading{}, restoreTabs{}, leavingWindow{};
    int zoom{100};
    float editWidth() const
    {
        return width - (home ? 105.f : reader() || interrupted() ? 88.f : 144.f);
    }
    void zoomButton(Canvas &c, float left, float top)
    {
        const bool hot = hover == ResetZoom;
        const auto color = zoom == 100 ? 0xffaabedb : 0xffa7d6ff;
        if (hot || zoom != 100)
            c.box(left, top + 1, 51, 23, 7, hot ? 0xff354c70 : 0xff223f61);
        wchar_t percent[12]{};
        swprintf_s(percent, L"%d%%", zoom);
        c.label(percent, left, top - 1, 51, 25, 12, hot ? art::white : color, zoom != 100);
        hits.push_back({left, top, 51, 25, ResetZoom});
    }
    wchar_t site[144]{};
    wchar_t updateVersion[18]{};
    wchar_t updateStatus[64]{};
    bool checkingUpdate{};
    bool showUpdateCheck() const
    {
#ifdef VH_DEV
        return false;
#else
        return !privacy() && !site[0];
#endif
    }
    bool installedCopy{}, updateSelected{};
    bool appBar() const
    {
        return site[0] && !full();
    }
    float barHeight() const
    {
        return appBar() ? 46.f : float(header);
    }
    bool compactMode() const
    {
        return toolEdge() >= 865 && !pending && toolEdge() - 477 < (slots() - pinCount) * 90.f + pinCount * Strip::pinnedWidth;
    }
    // Condense both ends of the toolbar together. Keep the same geometry for
    // painting, hit tests, tab reordering and the overflow menu anchor.
    bool narrowTools() const
    {
        return toolEdge() < 505 || (toolEdge() < 865 && slots() > 2);
    }
    float dnsLeft() const
    {
        return toolEdge() - (narrowTools() ? 187.f : toolEdge() < 865 ? 259.f : compactMode() ? 296.f : 383.f);
    }
    int px(float v) const
    {
        return static_cast<int>(std::round(v * scale));
    }
    void redraw() const
    {
        InvalidateRect(panel, nullptr, FALSE);
    }
    const Hit *selection() const
    {
        if (!locked && !appBar())
            for (const auto &hit : hits)
                if (hit.action == SelectTab + active)
                    return &hit;
        return nullptr;
    }
    bool introAllowed() const
    {
        BOOL enabled{};
        return tabMotion.enabled && SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &enabled, 0) &&
               enabled;
    }
    void beginIntro(ULONGLONG now, bool animate)
    {
        if (!intro.pending)
            return;
        intro.pending = false;
        if (animate && lastLayout == Layout::Start && !page && SetTimer(panel, introTimer, 15, nullptr))
        {
            intro.start = now;
            intro.duration = custom::duration(190);
            intro.progress = 0.f;
        }
    }
    float brandY() const
    {
        return y - (h < 650 ? 48.f : 62.f);
    }
    void invalidateIntro() const
    {
        // Cover the mark, both text runs and version throughout their rise.
        const float mid = w * .5f, title = brandY();
        RECT band{px(mid - 258), px(title - 35), px(mid + 226), px(title + 42)};
        InvalidateRect(panel, &band, FALSE);
    }
    void stopIntro()
    {
        if (intro.duration)
        {
            KillTimer(panel, introTimer);
            intro.duration = 0;
            intro.progress = 1.f;
            if (lastLayout == Layout::Start)
                invalidateIntro();
        }
    }
    void advanceIntro(ULONGLONG now)
    {
        if (!intro.duration)
            return;
        const auto elapsed = now - intro.start;
        if (elapsed >= intro.duration || lastLayout != Layout::Start || page)
            return stopIntro();
        intro.progress = vh_ease(elapsed, intro.duration);
        invalidateIntro();
    }
    void invalidateAccent() const
    {
        if (tabMotion.moving)
        {
            RECT dirty{px(tabMotion.left), 0, px(tabMotion.right), px(43)};
            if (tabMotion.stationary.width)
            {
                // The indicator travels under the intervening titles. Keep
                // the same outer bounds (and GDI+ slice origins) throughout.
                const auto &middle = tabMotion.stationary;
                const RECT left{dirty.left, 0, px(middle.x), dirty.bottom};
                const RECT right{px(middle.end()), 0, dirty.right, dirty.bottom};
                if (InvalidateRect(panel, &left, FALSE) && InvalidateRect(panel, &right, FALSE))
                    dirty.top = px(37);
            }
            InvalidateRect(panel, &dirty, FALSE);
            return;
        }
        if (const auto *hit = selection())
        {
            RECT band{px(hit->x), px(custom::current.lines == 2 ? 37.f : 39.f), px(hit->x + hit->w), px(43)};
            InvalidateRect(panel, &band, FALSE);
        }
    }
    void stopAccent()
    {
        if (tabMotion.running)
        {
            KillTimer(panel, accentTimer);
            tabMotion.running = false;
            tabMotion.progress = 1.f;
            invalidateAccent();
            recheckPointer |= tabMotion.moving;
            tabMotion.moving = false;
        }
    }
    void startAccent(ULONGLONG now, bool animate)
    {
        stopAccent();
        tabMotion.duration = custom::duration(120);
        if (animate && SetTimer(panel, accentTimer, 15, nullptr))
        {
            tabMotion.start = now;
            tabMotion.running = true;
            tabMotion.progress = 0.f;
        }
    }
    Strip stripLayout(int index) const;
    Strip stripLayout() const
    {
        return stripLayout(active);
    }
    // Capture only geometry from the last painted frame, including a partially
    // completed transition. The closed tab and its pixels can be freed at once.
    void rememberStrip(int removed, int opening)
    {
        auto &m = tabMotion;
        const float previousMid = selectionMid();
        stopAccent();
        m.pending = false;
        m.gap = {};
        m.removed = removed;
        m.opening = opening;
        m.previous = active == removed ? -1 : active - int(removed >= 0 && active > removed);
        m.oldEnd = 47;
        m.accentFrom = previousMid;
        if (locked || appBar() || !m.enabled || groups)
            return;
        for (auto &tab : tabs)
            tab.origin = {};
        for (const auto &hit : hits)
        {
            const int i = hit.action - SelectTab;
            if (i < 0 || i >= static_cast<int>(tabs.size()))
                continue;
            auto &old = tabs[i].origin;
            old = {hit.x, hit.w + 4};
            m.oldEnd = std::max(m.oldEnd, old.end());
            if (i == removed)
                m.gap = old;
            m.pending = true;
        }
    }
    float selectionMid() const
    {
        const auto *hit = selection();
        if (!hit)
            return 0;
        const float target = hit->x + hit->w / 2;
        return tabMotion.moving && tabMotion.accentFrom > 0
                   ? std::lerp(tabMotion.accentFrom, target, tabMotion.progress)
                   : target;
    }
    void animateStrip()
    {
        auto &m = tabMotion;
        if (!m.pending)
            return;
        m.pending = false;
        bool foreground = GetForegroundWindow() == root;
#ifdef VH_DEV
        foreground |= testMotion;
#endif
        if (!foreground || !m.enabled || locked || appBar() || !IsWindowVisible(root) || IsIconic(root))
            return;
        const auto layout = stripLayout();
        const float end = layout.end();
        m.oldEnd = std::min(m.oldEnd, dnsLeft() - (layout.shown < int(tabs.size()) ? 97.f : 47.f));
        m.left = std::min(m.oldEnd, end) - 4;
        m.right = m.oldEnd == end ? 0 : std::max(m.oldEnd, end) + 35;
        if (m.gap.width)
        {
            m.left = std::min(m.left, m.gap.x - 3);
            m.right = std::max(m.right, m.gap.end() + 3);
        }
        if (m.accentFrom > 0)
        {
            m.left = std::min(m.left, m.accentFrom - 58);
            m.right = std::max(m.right, m.accentFrom + 58);
        }
        m.stationary = {};
        const auto [first, lastIndex] = std::minmax(active, m.previous);
        bool fixed = m.removed < 0 && m.opening < 0 && !drag.id && !landing.id &&
                     first >= layout.first && lastIndex < layout.first + layout.shown;
        float edge = 47;
        for (int slot = 0; slot < layout.shown; ++slot)
        {
            const int i = layout.first + slot;
            auto &from = tabs[i].origin;
            const float target = layout.left(i);
            const float pitch = layout.span(i);
            // Compare before clamping: (x + width) - x can differ from
            // width even for a stationary tab in a fractional layout.
            fixed &= from.x == target && from.width == pitch;
            if (!from.width)
                from = {i == m.opening ? m.oldEnd : edge, 0};
            const float last = std::clamp(from.end(), edge, m.oldEnd);
            from.x = std::clamp(from.x, edge, last);
            from.width = last - from.x;
            edge = last;
            if (from.x != target || from.width != pitch || i == active || i == m.previous)
            {
                m.left = std::min(m.left, std::min(target, from.x) - 3);
                m.right = std::max(m.right, std::max(target + pitch, last) + 3);
            }
        }
        if (fixed && lastIndex - first < 6 && scale == 1.f && m.accentFrom > 0)
        {
            // Only the selection and the travelling indicator change. Keep
            // the original slice origins for scaled GDI+ antialiasing.
            m.left = std::min(m.accentFrom - 58, layout.left(first) - 3);
            m.right = std::max(m.accentFrom + 58, layout.left(lastIndex + 1) + 3);
        }
        // Each end keeps a neighbour and a padded edge. At six slots
        // apart there is at least one whole title left to skip.
        else if (fixed && lastIndex - first >= 6)
        {
            // Include both neighbouring tabs: the divider can change and
            // close glyphs can round differently at fractional DPI.
            const float begin = layout.left(first + 2);
            m.stationary = {begin, layout.left(lastIndex - 1) - begin};
        }
        m.left = std::max(42.f, m.left);
        startAccent(GetTickCount64(), true);
        m.moving = m.running;
        m.duration = custom::duration(m.opening >= 0 ? 190 : 160);
    }
    void advanceAccent(ULONGLONG now)
    {
        if (!tabMotion.running)
            return;
        const auto elapsed = now - tabMotion.start;
        if (elapsed >= tabMotion.duration)
            return stopAccent();
        tabMotion.progress = vh_ease(elapsed, tabMotion.duration);
        recheckPointer |= tabMotion.moving;
        invalidateAccent();
    }
    void drawAccent(Canvas &c, const Hit &hit) const
    {
        const float u = tabMotion.progress;
        const float mid = selectionMid();
        const float stretch = tabMotion.moving ? 40.f * u * (1 - u) : 0;
        const float radius = std::min(
            {std::min(43.f, hit.w * .28f) * (.32f + .68f * u) + stretch, mid - 47, dnsLeft() - 45 - mid});
        if (radius <= 0)
            return;
        const auto ink = vpn()                           ? 0xff8de6cb
                         : privacy()                     ? 0xffd2acff
                         : tabs[active].flags & gameTab  ? 0xffffca90
                         : tabs[active].flags & splitTab ? 0xff8de6cb
                                                         : custom::highlight(custom::current.accent);
        const int lines = custom::current.lines;
        if (lines || (tabs[active].flags & (gameTab | splitTab)))
            c.line(mid - radius, 41, mid + radius, 41, ink, lines == 3 ? 3.5f : 1.7f);
        if (lines == 2)
            c.line(mid - radius * .65f, 38, mid + radius * .65f, 38, ink, 1.f);
    }
    void invalidate(int action) const
    {
        if (!action)
            return;
        if (floating())
            for (const auto &r : sheetHits)
                if (r.action == action)
                {
                    RECT dirty{px(r.x - 3), px(r.y - 3), px(r.x + r.w + 3), px(r.y + r.h + 3)};
                    InvalidateRect(sheet, &dirty, FALSE);
                }
        if (action >= CloseTab && action < Primary)
            action -= CloseTab - SelectTab;
        // Some actions have two visible controls, for instance F9 in a reader.
        for (const auto &r : hits)
        {
            if (r.action != action)
                continue;
            RECT dirty{px(r.x - 3), px(r.y - 3), px(r.x + r.w + 3), px(r.y + r.h + 3)};
            InvalidateRect(panel, &dirty, FALSE);
        }
    }
    ULONGLONG hoverStart{};
    float hoverLevel{1.f};
    void stopHover()
    {
        if (hoverStart)
            KillTimer(panel, hoverTimer);
        hoverStart = 0;
        hoverLevel = 1.f;
    }
    void toggleMotion()
    {
        if (custom::current.motion == 0)
        {
            custom::current.motion = 100;
            tabMotion.requested = true;
        }
        else
            tabMotion.requested = !tabMotion.requested;
        refreshMotion();
    }
    void refreshMotion()
    {
        tabMotion.enabled = tabMotion.requested && custom::current.motion > 0 && motionAllowed();
        if (intro.duration && !introAllowed())
            stopIntro();
        if (!tabMotion.enabled)
        {
            stopHover();
            invalidate(hover);
            stopAccent();
            if (revealStart)
                advanceReveal();
        }
    }
    void advanceHover()
    {
        if (!hoverStart)
            return;
        const auto elapsed = GetTickCount64() - hoverStart;
        if (elapsed >= custom::duration(105))
            stopHover();
        else
        {
            hoverLevel = .18f + .82f * vh_ease(elapsed, custom::duration(105));
        }
        invalidate(hover);
    }
    void changeHover(int value)
    {
        if (hover == value)
            return;
        // The focused edit already has its outline. A settled active tab
        // likewise uses the full tint and white title, except for its X.
        const auto changesAppearance = [&](int action) {
            return (action != Address || focusedField != edit) &&
                   (action != SelectTab + active || tabMotion.moving);
        };
        if (changesAppearance(hover))
            invalidate(hover);
        const bool repaint = changesAppearance(value);
        if (repaint)
            invalidate(value);
        stopHover();
        hover = value;
        // Site app controls switch colours immediately, without hoverLevel.
        if (repaint && tabMotion.enabled && !appBar() &&
            ((value >= SelectTab && value < Primary) || value == New || value == Downloads || value == Menu ||
             value == Private || value == Dns || value == PowerMode || value == Protection ||
             value == Reload || value == Stop || value == Back || value == Forward || value == Protect ||
             (value == Alternate && !home && !reader()) || value == SiteControls) &&
            GetForegroundWindow() == root && SetTimer(panel, hoverTimer, 15, nullptr))
        {
            hoverLevel = .18f;
            hoverStart = GetTickCount64();
        }
    }
    void restoreHover()
    {
        if (!recheckPointer || drag.moving || landing.id)
            return;
        recheckPointer = false;
        POINT point{};
#ifdef VH_DEV
        if (testPointer)
            point = *testPointer;
        else
#endif
        {
            if (!GetCursorPos(&point) || WindowFromPoint(point) != panel || !ScreenToClient(panel, &point))
                return;
            TRACKMOUSEEVENT track{sizeof(track), TME_LEAVE, panel, 0};
            TrackMouseEvent(&track);
        }
        changeHover(hit(float(point.x) / scale, float(point.y) / scale));
    }
    void resetTargets()
    {
        if (drag.id)
            endDrag(false);
        // A start-to-start switch only refreshes the strip. Damage the old
        // shortcuts before losing their coordinates, including keyboard focus.
        invalidate(hover);
        invalidate(keyFocus);
        hits.clear();
        stopHover();
        recheckPointer = true;
        hover = pressed = 0;
        pressedId = 0;
    }
    int hit(float a, float b, bool inSheet = false) const
    {
        for (const auto &r : inSheet ? sheetHits : hits)
            if (a >= r.x && a < r.x + r.w && b >= r.y && b < r.y + r.h)
                return r.action;
        return 0;
    }
    int startFocus(int from, bool previous) const
    {
        const auto &tiles = custom::current.tiles;
        const std::array order{Address,links[tiles[0]],links[tiles[1]],links[tiles[2]],links[tiles[3]],
                               Favorites, HomeTabs, Customize, PrivacyInfo};
        if (reader())
        {
            if (from == Alternate)
                return previous ? Address : PrivacyInfo;
            if (from == PrivacyInfo)
                return previous ? Alternate : Address;
            return previous ? PrivacyInfo : Alternate;
        }
        if (privacy())
            return from == PrivacyInfo ? Address : PrivacyInfo;
        const auto found = std::find(order.begin(), order.end(), from);
        const auto position = found == order.end() ? 0 : size_t(found - order.begin());
        const auto delta = previous ? order.size() - 1 : 1;
        return order[(position + delta) % order.size()];
    }
    void focus() const
    {
        if (page || locked)
        {
            SetFocus(panel);
            return;
        }
        SetFocus(edit);
        SendMessage(edit, EM_SETSEL, 0, -1);
    }
    // The address belongs to a separate EDIT child. On a normal site-to-site
    // switch it still receives the new URL. Reuse only the surrounding paint
    // when both documents have the same controls and no structural change.
    bool sameWebBar(int next, bool nextLoading, bool nextReadable) const
    {
        if (full() || site[0] || page || guarded || orderDirty || toolsChanged ||
            drag.id || landing.id || focusedField || hover || keyFocus || hits.empty() ||
            addressFailed || loading != nextLoading || readable != nextReadable ||
            active < 0 || active >= int(tabs.size()) || next < 0 || next >= int(tabs.size()))
            return false;
        const int from = tabs[active].flags, to = tabs[next].flags;
        constexpr int otherView = 4 | 8 | 256 | 4096; // private, reader, interrupted, VPN
        return !((from | to) & otherView) && !((from ^ to) & 2); // keep-awake pin
    }
    RECT tabDamage() const
    {
        // With all tabs still at their preferred width, appending after the
        // active tab only moves the plus button and changes the last two
        // tabs. Include the divider just before the old selection.
        const LONG left = px(42);
        if (appendOnly && active > 0 && active == int(tabs.size()) - 1 && !groups && !pinCount)
        {
            const auto strip = stripLayout();
            if (strip.shown == slots() && strip.width == float(custom::current.width))
            {
                // Keep paintStrip's slice origins. GDI+ can round translated
                // paths differently at fractional scale.
                const LONG offset = px(strip.left(active - 1) - 4) - left;
                return {left + offset / stripSlice * stripSlice, 0, px(strip.end() + 35), px(43)};
            }
        }
        return {left, 0, px(dnsLeft()), px(43)};
    }
    bool layout(int previousTab = -1, bool tabsOnly = false)
    {
        RECT rect{};
        GetClientRect(root, &rect);
        if (IsIconic(root) || rect.right == 0 || rect.bottom == 0)
        {
            custom::clockTimer(panel,false);
            custom::updateImage(false);
            return true;
        }
        const UINT windowDpi = GetDpiForWindow(root);
        const float system = windowDpi ? float(windowDpi) / 96.f : 1.f;
        // Keep the settings sheet reachable on small displays.
        const float dpi = std::min(system * float(custom::current.scale) / 100.f,
                                   std::max(system, std::min(float(rect.right)/560.f, float(rect.bottom)/470.f)));
        const bool normalHome = home && !privacy() && !reader() && !locked && page != 3;
        custom::clockTimer(panel, normalHome && custom::current.clock);
        custom::updateImage(normalHome);
        const bool web = !full();
        Layout layoutKind = appBar() ? Layout::Site : web ? Layout::Web : Layout::Other;
        if (home && page != 3 && !locked)
            layoutKind = privacy() ? Layout::PrivateStart : reader() ? Layout::ReaderStart : Layout::Start;
        // The web toolbar is above the WebView bounds. Refresh it without
        // repositioning the child windows on every title or URL change.
        // The tab array may already have replaced the active slot. Compare
        // against the actual route shown by the last home layout.
        const int privateRoute = layoutKind == Layout::PrivateStart && vpn() ? 1 + torStatus() : 0;
        if (privateRoute == lastPrivateRoute && layoutKind != Layout::Other && lastLayout == layoutKind &&
            scale == dpi && px(w) == rect.right &&
            (home || width == w - (bookButton() && !reader() ? 242.f : 201.f)) && px(h) == rect.bottom &&
            font)
        {
            if (previousTab >= 0 && (home || layoutKind == Layout::Web))
            {
                // VectraFlux: keep the Windows damage region disjoint. Include the
                // divider immediately before each selection and the accent below.
                const auto layout = stripLayout();
                for (const int index : {previousTab, active})
                {
                    RECT part{px(layout.left(index) - 4), 0, px(layout.left(index + 1) + 1), px(43)};
                    InvalidateRect(panel, &part, FALSE);
                }
            }
            else if (tabsOnly && (layoutKind == Layout::Start || layoutKind == Layout::Web) && !toolsChanged)
            {
                // Include the new-tab button and overflow count. The logo and
                // stationary tools have their own hover/notification damage.
                const RECT strip = tabDamage();
                InvalidateRect(panel, &strip, FALSE);
            }
            else
            {
                RECT strip{0, 0, rect.right, web ? px(barHeight()) : px(43)};
                InvalidateRect(panel, &strip, FALSE);
            }
            return placeSheet();
        }
        lastLayout = layoutKind;
        lastPrivateRoute = privateRoute;
        if (!font || scale != dpi)
        {
            auto next = CreateFont(-int(std::lround(14 * dpi)), 0, 0, 0, FW_NORMAL, FALSE, FALSE, FALSE,
                                   DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
                                   CLEARTYPE_QUALITY, DEFAULT_PITCH, L"Segoe UI");
            if (!next)
                return false;
            scale = dpi;
            SendMessage(edit, WM_SETFONT, reinterpret_cast<WPARAM>(next), FALSE);
            if (destination)
                SendMessage(destination, WM_SETFONT, reinterpret_cast<WPARAM>(next), FALSE);
            if (font)
                DeleteObject(font);
            font = next;
        }
        w = float(rect.right) / scale;
        h = float(rect.bottom) / scale;
        width = home ? std::min(636.f, w - 64) : w - (bookButton() && !reader() ? 242.f : 201.f);
        x = home ? (w - width) / 2 : 132;
        // A whole logical origin keeps the search lens on the same samples
        // across the full and banded GDI+ paths at fractional display scales.
        y = home ? std::max(144.f, std::round(h * .335f - 21)) : addressY;
        ShowWindow(edit, page == 3 || locked || appBar() ? SW_HIDE : SW_SHOWNOACTIVATE);
        if (destination)
        {
            const float area = std::min(838.f, w - 48);
            ShowWindow(destination, page == 3 && !locked ? SW_SHOWNOACTIVATE : SW_HIDE);
            SendMessage(destination, WM_SETFONT, reinterpret_cast<WPARAM>(font), FALSE);
            MoveWindow(destination, px((w - area) / 2 + 15), px(fileY() + 12), px(area - 30), px(23), TRUE);
        }
        SetWindowPos(panel, HWND_TOP, 0, 0, rect.right, full() ? rect.bottom : px(barHeight()),
                     SWP_NOACTIVATE);
        MoveWindow(edit, px(x + (home ? 49.f : 40.f)), px(y + (home ? 19.f : 6.f)), px(editWidth()), px(20),
                   TRUE);
        redraw();
        return placeSheet();
    }
    void backdrop(void *pixels, const RECT &r) const
    {
        if (pixels && home && page != 3 && !locked && r.bottom > px(43) && w > 0 && h > 0)
        {
            const art::Horizon scene{static_cast<art::C *>(pixels),
                         int(r.left),
                         int(r.top),
                         int(r.right),
                         int(r.bottom),
                         px(w),
                         px(h),
                         privacy()};
            if (privacy() || reader() || !custom::background(scene))
                scene.draw();
        }
    }
    void paint(Canvas &c, bool drawHome, HDC stripTarget = nullptr)
    {
        using namespace art;
        hits.clear();
        if (locked)
        {
            c.g.Clear(Color(0xff100f20));
            rail.paint(c, root, w);
            c.lock(w / 2, h / 2 - 62, 2, 0xffccb3ff);
            c.label(L"Aba privada oculta", 0, h / 2 - 28, w, 38, 23, white, true);
            c.label(L"O conteúdo foi ocultado ao sair da janela.", 0, h / 2 + 14, w, 25, 14, muted);
            chip(c, w / 2 - 82, h / 2 + 57, 164, L"Mostrar aba", Unlock, true);
            return;
        }
        if (page == 3 || reading() || interrupted())
            c.g.Clear(Color(0xff0e1320));
        SolidBrush bg{Color(privacy() ? 0xff19152b : custom::base(custom::current.theme))};
        // Keep antialiased outer edges outside the client. A partial paint
        // may have no wallpaper underneath, or may reuse the previous slice.
        c.g.FillRectangle(&bg, -1.f, -1.f, w + 2, home || page == 3 ? 44.f : float(header + 1));
        rail.paint(c, root, w);
        c.logo(23, 21, .39f);
        if (appBar())
        {
            auto control = [&](float cx, int action) {
                hits.push_back({cx - 17, 6, 34, 34, action});
                if (hover == action)
                    c.box(cx - 16, 7, 32, 32, 9, 0xff25324a);
            };
            control(60, Back);
            c.arrow(60, 23, -1.f, white);
            control(98, loading ? Stop : Reload);
            c.reload(98, 23, loading, white);
            const float room = w - 433;
            const size_t capacity = static_cast<size_t>(std::max(12.f, room / 8.3f));
            const auto len = wcslen(site);
            // Retain the domain suffix and any non-default port on narrow windows.
            const bool clipped = len > capacity;
            if (clipped)
                c.label(L"…", 121, 5, 15, 34, 14, muted);
            c.label(clipped ? site + len - capacity : site, clipped ? 137.f : 121.f, 5, room, 34, 14,
                    0xffcbd8ef, false, false, L"Consolas");
            zoomButton(c, w - 286, 10);
            control(w - 211, Downloads);
            c.download(w - 211, 23, .9f, downloads ? 0xff8fe8ca : muted);
            control(w - 171, Protection);
            c.shield(w - 171, 23, .92f, paused ? 0xffffc68f : 0xff8fe8ca);
            chip(c, w - 146, 7, 136, L"Abrir navegador", ExpandSite);
            c.line(0, 45, w, 45, 0xff24314b, 1);
            return;
        }
        const int n = static_cast<int>(tabs.size());
        const float dnsX = dnsLeft();
        const auto layout = stripLayout();
        const int start = layout.first, shown = layout.shown;
        const bool overflow = shown < slots();
        const auto &m = tabMotion;
        const float u = m.moving ? m.progress : 1.f;
        const float end = layout.end();
        const float plus = std::lerp(m.oldEnd, end, u);
        const C base = privacy() ? 0xff19152b : custom::base(custom::current.theme);
        if (m.moving && m.gap.width)
        {
            // Shrink into the seam. Never retain a title, favicon or control
            // from a closed page, even for a single frame.
            const float seam = layout.left(std::clamp(m.removed, start, start + shown));
            const float x0 = std::lerp(m.gap.x, seam, u);
            const float span = std::min(plus - x0, m.gap.width * (1 - u)) - 5;
            if (span > 4)
            {
                const float dy = 12 * u;
                c.box(x0, 7 + dy, span, 28 - 2 * dy, std::min({7.f, span * .49f, 14.f - dy}),
                      Horizon::mix(privacy() ? 0xff44345d : 0xff263b5b, base, u));
            }
        }
        // Paint the lifted item last. All drag math uses the original slots,
        // so crossing an animated neighbour never changes the target twice.
        int lift = -1, lifted = 0;
        if (drag.moving)
        {
            lift = drag.slot;
            lifted = drag.count;
        }
        else if (landing.id && !groups)
            for (int k = start; k < start + shown; ++k)
                if (tabs[k].id == landing.id)
                {
                    lift = k;
                    lifted = 1;
                    break;
                }
        for (int pass = start; pass < start + shown + lifted; ++pass)
        {
            const bool floatingTab = pass >= start + shown;
            if (!floatingTab && pass >= lift && pass < lift + lifted)
                continue;
            const int slot = floatingTab ? lift + pass - start - shown : pass;
            if (slot < start || slot >= start + shown)
                continue;
            const int i = groups ? groups->items[slot] : slot;
            const float pitch = layout.span(slot);
            const float at =
                layout.left(slot) + (drag.moving   ? dragShift(slot, layout.span(drag.slot, drag.count))
                                     : floatingTab ? landing.delta
                                                   : 0.f);
            if (i < 0)
            {
                drawGroup(c, -1 - i, at, pitch);
                continue;
            }
            const auto &tab = tabs[i];
            const float tx = std::lerp(tab.origin.x, at, u);
            const float tw = std::lerp(tab.origin.width, pitch, u);
            if (tw < 6)
                continue;
            const bool current = i == active, pinned = (tab.flags & pinnedTab) != 0;
            const bool hot = hover == SelectTab + i || hover == CloseTab + i;
            const bool close = !pinned && tw >= 58 && (current || custom::current.close == 1 ||
                (hot && custom::current.close == 0));
            if (close)
                hits.push_back({tx + tw - 28, 7, 24, 28, CloseTab + i});
            hits.push_back({tx, 4, tw - 4, 35, SelectTab + i});
            if (!current && !c.visible(tx, 3, tw, 37))
                continue;
            // The reusable DIB has a rectangular clip. Consult the actual
            // target as well so coalesced hover or favicon damage still wins.
            if (stripTarget && !current && !(tab.flags & (gameTab | splitTab)))
            {
                const RECT body{px(tx - 2), 0, px(tx + tw + 2), px(37)};
                if (!RectVisible(stripTarget, &body))
                    continue;
            }
            const bool opening = m.moving && i == m.opening;
            const float weight = current           ? (i == m.previous ? 1.f : .35f + .65f * u)
                                 : i == m.previous ? 1.f - u
                                                   : 0;
            const C tint = tab.flags & 4 ? 0xff423158 : custom::current.theme == 0 ? 0xff263956 :
                Horizon::mix(base, custom::highlight(custom::current.accent), .22f);
            const bool pairing = floatingTab && drag.pairing;
            const auto surface =
                pairing ? 0xff173e3c
                : floatingTab
                    ? (privacy() ? 0xff443259 : 0xff263e61)
                    : Horizon::mix(hot ? Horizon::mix(base, 0xff192841, hoverLevel) : base, tint, weight);
            // Keep the drag pitch and pointer targets stable. Only the
            // painted surface retreats, including pinned and moving tabs.
            constexpr float gutter = 2.f;
            const float face = tw - 4 - 2 * gutter;
            const float radius = float(custom::current.radius);
            if (floatingTab && drag.moving)
                c.box(tx + gutter, 10, face, 27, radius, 0x8c020713);
            if (weight > 0 || hot || opening || floatingTab || pinned)
            {
                const float inset = opening ? 6 * (1 - u) : 0;
                c.box(tx + gutter, 7.5f + inset, face, 27 - 2 * inset, radius, surface,
                      pairing       ? 0xff7be0bc
                      : floatingTab ? 0xff98c6ff
                      : pinned      ? 0xff394f70
                                    : 0);
            }
            else if (slot + 1 < start + shown && i + 1 != active)
                c.line(tx + tw - 2, 16, tx + tw - 2, 26, 0xff263249, 1);
            if (tab.group)
                c.line(tx + 3, 6, tx + tw - 7, 6, groupColors[tab.group->color], 2);
            if (!current && (tab.flags & (gameTab | splitTab)))
                c.line(tx + 10, 36, tx + tw - 14, 36, tab.flags & gameTab ? 0xffffca90 : 0xff8de6cb, 1.5f);
            if (current)
                drawAccent(c, hits.back());
            if (tw < 30 || !c.visible(tx, 3, tw, 37))
                continue;
            if (pairing)
            {
                c.label(tw >= 112 ? L"+   Agrupar" : L"Agrupar", tx, 4, tw - 4, 33, 12, 0xffacffe1, true);
                continue;
            }
            const float inset = std::clamp((tw - 80) / 30, 0.f, 1.f);
            const bool audio = !pinned && showSound(i) && tw >= (close ? 74.f : 48.f);
            const float audioWidth = audio ? 20.f : 0.f;
            // In a narrow active tab, spend the space of the generic home/dot
            // glyph on the title. Never remove a favicon or a state indicator.
            const bool titleOnly = close && tw >= 78 && tw < 96 && !audio &&
                                   !(tab.flags & (1 | 2 | 4 | 8 | 16 | 64 | 4096)) &&
                                   !(custom::current.icons && tab.icon);
            const bool iconOnly = pinned || tw < (close ? 78.f : 60.f) + audioWidth;
            const float sx = iconOnly ? tx + (tw - (close ? 28 : 4) - audioWidth) * .5f : tx + 13 + 3 * inset;
            if (audio)
            {
                const bool solo = (tab.flags & focusedSound) != 0;
                const bool silent = !solo && (tab.flags & (mutedSound | suppressedSound));
                const auto color = solo                          ? 0xffddc3ff
                                   : tab.flags & suppressedSound ? muted
                                   : silent                      ? 0xffffc68f
                                                                 : 0xff8de6cb;
                c.speaker(iconOnly ? sx + audioWidth : tx + tw - (close ? 38.f : 16.f), 21, silent, solo,
                          color);
            }
            if (tab.flags & 4096)
                c.shield(sx, 21, .78f, 0xff86e4c7);
            else if (tab.flags & 4)
                c.lock(sx, 21, .67f, tab.flags & 1 ? 0xff9889ba : 0xffd5bfff);
            else if (tab.flags & 64)
                c.label(L"↻", sx - 9, 5, 18, 32, 16, 0xffacc4ed);
            else if (tab.flags & 16)
                c.clock(sx, 21, 0xffffca90);
            else if (tab.flags & 8)
                c.book(sx, 21, .60f);
            else if (custom::current.icons && tab.icon && c.visible(sx - 9, 12, 18, 18))
            {
                Bitmap glyph(20, 20, 80, PixelFormat32bppPARGB, reinterpret_cast<BYTE *>(tab.icon->data()));
                c.g.DrawImage(&glyph, sx - 8, 13.f, 16.f, 16.f);
                if (tab.flags & 3)
                {
                    c.dot(sx + 6, 27, 4.f, surface);
                    c.dot(sx + 6, 27, 2.7f, tab.flags & 2 ? 0xff8ae6c7 : 0xffa4b2d1);
                }
            }
            else if (tab.flags & 1)
            {
                c.dot(sx, 21, 5.6f, 0xffa4b2d1);
                c.dot(sx + 2.5f, 19, 5, surface);
            }
            else if (tab.flags & 2)
                c.pin(sx, 21, .74f, 0xff8ae6c7);
            else if (!titleOnly && (tab.flags & 2048))
                c.house(sx, 21, blue);
            else if (pinned)
                c.pin(sx, 21, .82f, blue);
            else if (!titleOnly)
                c.dot(sx, 21, 3.5f, blue);
            const float offset = titleOnly ? 11.f : 23 + 5 * inset;
            const float labelWidth = tw - offset - (close ? 28.f : 7.f) - audioWidth;
            if (!iconOnly)
            {
                const C ink = current || hot ? white : 0xffbccae3;
                const bool shortHome = (tab.flags & (2048 | 8 | 4)) == 2048 && labelWidth < 62;
                const float fade =
                    opening ? std::clamp((tw - 92) / std::clamp(pitch - 92, 1.f, 36.f), 0.f, 1.f) : 1.f;
                c.label((tab.flags & 4096)
                            ? (((tab.flags >> 13) & 3) ? L"VectraVPN · Tor" : L"VectraVPN · WARP")
                        : shortHome ? L"Nova"
                                    : tab.title.c_str(),
                        tx + offset, 4, labelWidth - 2, 33, 12.5f, Horizon::mix(surface, ink, fade), false, false,
                        current ? L"Segoe UI Semibold" : L"Segoe UI");
            }
            if (close)
            {
                const float cx = tx + tw - 16;
                if (hover == CloseTab + i)
                    c.dot(cx, 21.5f, 7 + 2 * hoverLevel, Horizon::mix(surface, 0xff576789, hoverLevel));
                const auto ink = hover == CloseTab + i ? white : 0xffb8c6df;
                c.line(cx - 3.2f, 18.3f, cx + 3.2f, 24.7f, ink, 1.35f);
                c.line(cx - 3.2f, 24.7f, cx + 3.2f, 18.3f, ink, 1.35f);
            }
        }
        auto button = [&](float bx, float by, int action) {
            hits.push_back({bx - 17, by - 17, 34, 34, action});
            if (hover == action)
                c.dot(bx, by, 14, Horizon::mix(base, 0xff323f58, hoverLevel));
            if (action == New)
            {
                const float r = 5.5f + (hover == New ? hoverLevel : 0);
                c.line(bx - r, by, bx + r, by, white);
                c.line(bx, by - r, bx, by + r, white);
            }
            else if (action == Protect)
                c.pin(bx, by, 1.f, (active < n && (tabs[active].flags & 2)) ? 0xff7ee5c3 : muted);
            else if (action == Alternate)
            {
                if (reader())
                    c.box(bx - 15, by - 15, 30, 30, 8, 0xff204943);
                c.book(bx, by, .86f);
            }
            else if (action == Back || action == Forward)
                c.arrow(bx, by, action == Back ? -.84f : .84f, 0xffd4dff1);
            else
                c.reload(bx, by, action == Stop, white);
        };
        button(plus + 17, 21, New);
        if (linkOver && !locked && !page)
        {
            const float wide = std::min(226.f, dnsX - 60);
            c.box(47, 4, wide, 35, 11, 0xff173550, 0xff8fc8ff);
            c.label(wide >= 180 ? L"+   Abrir em nova aba" : L"+   Nova aba", 47, 4, wide, 35, 13, art::white,
                    true);
        }
        if (overflow)
        {
            // A background tab can be outside the visible strip. Keep one
            // stable target for the complete list, even at minimum width.
            float left = dnsX - 55;
            c.box(left, 8, 44, 26, 8, hover == ListTabs ? 0xff314967 : 0xff202d43, 0xff3b4f6e);
            c.label(std::to_wstring(n).c_str(), left + 1, 7, 29, 27, 12, white, true);
            c.line(left + 30, 20, left + 34, 24, 0xffadc6f5, 1.4f);
            c.line(left + 34, 24, left + 38, 20, 0xffadc6f5, 1.4f);
            hits.push_back({left, 5, 44, 32, ListTabs});
        }
        const float right = toolEdge();
        const auto shieldColor = paused ? 0xffffc68f : 0xff8fe8ca;
        if (narrowTools())
        {
            // Five distinct 34 DIP targets, even when only 560 DIP are available.
            const auto compactButton = [&](int index, int action, bool selected, C surface) {
                const float cx = dnsX + 17 + index * 36;
                hits.push_back({cx - 17, 4, 34, 34, action});
                if (selected || hover == action)
                    c.dot(cx, 21, 14, selected ? surface : Horizon::mix(base, surface, hoverLevel));
                return cx;
            };
            const auto net = compactButton(0, Dns, page == 5 || dnsWaiting, 0xff243653);
            c.globe(net, 21, dnsWaiting ? 0xffffc46c : (vpn() || (dnsSelected > 0 && !dnsWindows))
                                                        ? 0xff80e8cb : 0xff93baff);
            c.lock(compactButton(1, Private, privacy(), 0xff39304e), 21, .94f,
                   privacy() ? 0xffdfc2ff : 0xffc1b3e0);
            const auto arrow = compactButton(2, Downloads, page == 1 || page == 3, 0xff243653);
            c.download(arrow, 21, .9f, 0xffcbd7ef);
            if (downloads || pending)
                c.dot(arrow + 9, 12, 3.5f, pending ? 0xffffc994 : 0xff6e9eff);
            c.shield(compactButton(3, Protection, page == 2 || paused,
                                   paused ? 0xff412c27 : 0xff1e4545), 21, .91f, shieldColor);
            compactButton(4, Menu, false, 0xff2b364c);
        }
        else
        {
            if (page == 5 || hover == Dns || dnsWaiting)
                c.box(dnsX + 1, 7, 60, 28, 12,
                      dnsWaiting ? 0xff463729 : Horizon::mix(base, 0xff243653, page == 5 ? 1.f : hoverLevel));
            const auto tint =
                dnsWaiting ? 0xffffc46c : (dnsSelected > 0 && !dnsWindows ? 0xff80e8cb : 0xff93baff);
            c.globe(dnsX + 14, 21, vpn() ? 0xff86e4c7 : tint);
            c.label(vpn() ? L"VPN" : L"DNS", dnsX + 23, 6, 36, 28, 12, vpn() ? 0xff86e4c7 : 0xffc7d7ef);
            hits.push_back({dnsX, 5, 62, 32, Dns});
            if (compactMode())
            {
                if (hover == PowerMode)
                    c.dot(right - 213, 21, 14, Horizon::mix(base, 0xff243653, hoverLevel));
                c.gauge(right - 213, 21, mode);
                hits.push_back({right - 230, 5, 34, 32, PowerMode});
            }
            else if (right >= 865)
            {
                const bool waiting = pending && page == 0;
                if (waiting || hover == PowerMode)
                    c.box(right - 311, 7, 114, 28, 12,
                          waiting ? 0xff423221 : Horizon::mix(base, 0xff243653, hoverLevel));
                if (waiting)
                    c.dot(right - 299, 21, 3.5f, 0xffffbf6d);
                else
                    c.gauge(right - 299, 21, mode);
                c.label(waiting ? L"Salvar arquivo" : modes[mode], right - 286, 7, 89, 26, 12,
                        waiting ? 0xffffcf90 : 0xffc7d7ef, false, false);
                hits.push_back({right - 311, 6, 116, 30, waiting ? Downloads : PowerMode});
            }
            c.line(right - 192, 13, right - 192, 29, 0xff344158, 1);
            auto tool = [&](float cx, int action, bool selected) {
                hits.push_back({cx - 17, 4, 34, 34, action});
                if (hover == action || selected)
                    c.dot(cx, 21, 14,
                          selected ? 0xff39304e : Horizon::mix(base, 0xff2b364c, hoverLevel));
            };
            tool(right - 171, Private, privacy());
            c.lock(right - 171, 21, .94f, privacy() ? 0xffdfc2ff : 0xffc1b3e0);
            tool(right - 133, Downloads, page == 1 || page == 3);
            c.download(right - 133, 21, .9f, downloads ? 0xff9ec8ff : 0xffcbd7ef);
            if (downloads)
            {
                c.dot(right - 124, 12, 8, pending ? 0xffffc994 : 0xff6e9eff);
                c.label(downloads > 9 ? L"+" : std::to_wstring(downloads).c_str(), right - 132, 3, 16, 17, 10,
                        0xff091528, true);
            }
            c.box(right - 109, 7, 60, 28, 14,
                  paused ? 0xff412c27
                  : hover == Protection || page == 2
                      ? Horizon::mix(0xff112d33, 0xff1e4545, page == 2 ? 1.f : hoverLevel)
                      : 0xff112d33);
            if (hover == Protection)
                c.label(L"AdBlock", right - 109, 6, 60, 29, 12, shieldColor, true);
            else
            {
                c.shield(right - 93, 21, .85f, shieldColor);
                c.label(paused         ? L"–"
                        : !blocked     ? L"0"
                        : blocked > 99 ? L"99+"
                                       : std::to_wstring(blocked).c_str(),
                        right - 85, 6, 33, 29, 12, shieldColor, true);
            }
            hits.push_back({right - 110, 4, 62, 34, Protection});
            tool(right - 26, Menu, false);
        }
        for (float offset : {-6.f, 0.f, 6.f})
            c.dot(right - 26 + offset, 21, 1.65f, white);
        if (updateVersion[0])
        {
            c.dot(right - 16, 11, 7, updateSelected ? 0xff86e4c7 : 0xffffcf90);
            c.line(right - 16, 14, right - 16, 8, base, 1.5f);
            c.line(right - 19, 11, right - 16, 8, base, 1.5f);
            c.line(right - 13, 11, right - 16, 8, base, 1.5f);
        }
        if (page == 3)
        {
            panels(c);
            return;
        }
        if (home)
            startPage(c, drawHome);
        else
        {
            button(24, navigationY, Back);
            button(64, navigationY, Forward);
            button(104, navigationY, loading ? Stop : Reload);
            if (bookButton())
                button(w - (reader() ? 33 : 74), navigationY, Alternate);
            if (reader())
            {
                c.book(26, 114, .77f);
                const auto hint =
                    autoReader() ? (w < 740 ? L"Leitura automática   ·   Sem SmartScreen"
                                            : L"Leitura automática   ·   Texto e links   ·   Sem SmartScreen")
                                 : (w < 740 ? L"Leitura   ·   Sem SmartScreen"
                                            : L"Leitura   ·   Somente texto e links   ·   Sem SmartScreen");
                c.label(hint, 45, 96, w - 250, 35, 13, 0xffa1e9d8, false, false);
                chip(c, w - 190, 97, 172, L"Site completo    F9", Alternate);
                c.line(0, readingTop - 1, w, readingTop - 1, 0xff253044, 1);
                if (loading)
                    c.label(L"Carregando a leitura…", 0, readingTop + 48, w, 42, 18, muted);
            }
            else
                button(w - 33, navigationY, Protect);
        }
        const float bh = home ? 56.f : addressH, cy = y + bh / 2;
        const float arrow = x + width - (home ? 29.f : 21.f);
        if (c.visible(x - 4, y - 4, width + 8, bh + 8))
        {
            const bool focused = focusedField == edit;
            const C glow = reader() || vpn() ? 0xff8ce8cc : privacy() ? 0xffcbb0ff :
                custom::highlight(custom::current.accent);
            const float radius = home ? 22.f : 14.f;
            if (home)
            {
                c.box(x - 3, y - 3, width + 6, bh + 6, radius + 3,
                      focused ? (glow & 0xffffff) | 0x40000000 : 0x35040a1e);
            }
            c.box(x, y, width, bh, radius, field,
                  focused || hover == Address ? glow
                  : privacy()                 ? 0xff926bb8
                  : home                      ? 0xff6078a1
                                              : 0xff304467);
            if (home)
            {
                Pen lens{Color(0xffb6c9ec), 1.8f};
                c.g.DrawEllipse(&lens, x + 20, cy - 8, 13.f, 13.f);
                c.line(x + 31, cy + 3, x + 36, cy + 8, 0xffb6c9ec, 1.8f);
            }
            else if (hover == SiteControls && !reader() && !interrupted())
            {
                c.dot(x + 20, cy, 14, Horizon::mix(field, 0xff354c70, hoverLevel));
                c.line(x + 13, cy - 3, x + 27, cy - 3, glow, 1.5f);
                c.line(x + 13, cy + 3, x + 27, cy + 3, glow, 1.5f);
                c.dot(x + 17, cy - 3, 2.5f, glow);
                c.dot(x + 23, cy + 3, 2.5f, glow);
            }
            else if (privacy())
                c.lock(x + 20, cy, .84f, 0xffd3bfff);
            else if (reader())
                c.book(x + 20, cy, .72f);
            else
                c.globe(x + 20, cy, 0xff97b1dc);
            if (home)
                c.dot(arrow, cy, 18, hover == Submit ? white : glow);
            else if (hover == Submit)
                c.dot(arrow, cy, 13, white);
            c.arrow(arrow, cy, home ? 1.f : .82f, home || hover == Submit ? 0xff0d1933 : glow);
        }
        if (!home && !reader() && !interrupted())
            zoomButton(c, arrow - 78, cy - 12.5f);
        hits.push_back({arrow - 21, y, 42, bh, Submit});
        if (!home && !reader() && !interrupted() && !page && !loading)
            hits.push_back({x + 2, y, 36, bh, SiteControls, tabs[active].id});
        hits.push_back({x, y, width, bh, Address});
        if (interrupted())
        {
            const float center = std::max(150.f, (h + header) / 2);
            c.label(L"A página foi interrompida", 0, center - 68, w, 35, 23, white, true);
            c.label(L"Confira o endereço antes de abrir de novo.", 0, center - 29, w, 26, 14, muted);
            chip(c, w / 2 - 104, center + 18, 208, L"Reabrir endereço    F5", Reload, true);
        }
    }
};
Shell ui;
#include "appearance.hpp"
#include "customize.hpp"
#include "snapshot.hpp"
void Shell::startPage(Canvas &c, bool draw)
{
    using namespace art;
    const float mid = w * .5f;
    const bool compact = h < 650;
    const bool special = privacy() || reader();
    const float titleY = brandY() + (special ? 0.f : 8.f * (1.f - intro.progress));
    if (draw && special)
    {
        const bool secret = privacy();
        const float offset = vpn() ? 95.f : secret ? 142.f : 99.f;
        const C ink = secret && !vpn() ? 0xffd1b7ff : 0xff9df2da;
        c.box(mid - offset - 20, titleY - 20, 40, 40, 12, secret && !vpn() ? 0xff392a57 : 0xff163746);
        if (vpn())
            c.shield(mid - offset, titleY, 1.05f, ink);
        else if (secret)
            c.lock(mid - offset, titleY, 1.15f, ink);
        else
            c.book(mid - offset, titleY, .98f);
        c.label(vpn()    ? L"VectraVPN"
                : secret ? L"Navegação privada"
                         : L"Leitura leve",
                mid - offset + 30, titleY - 25, offset * 2 + 10, 48, 29, white, false, false,
                L"Segoe UI Semibold");
        const float note = y + (compact ? 65.f : 78.f);
        c.box(mid - 248, note, 496, secret ? 83.f : 61.f, 15, 0xdb111b34, 0x596b86ad);
        if (secret)
        {
            const int tor = torStatus();
            c.label(tor == 1   ? L"Conectando ao Tor… Você já pode digitar."
                    : tor == 2 ? L"Tor inicializado · confira a saída no botão VPN."
                    : tor == 3 ? L"Tor indisponível · tráfego bloqueado. Tente pelo botão VPN."
                    : vpn()    ? L"Nesta aba, a conexão passa pela Cloudflare."
                               : L"Sessão separada, somente em HTTPS.",
                    0, note + 6, w, 23, 14, ink, true);
            c.label(tor     ? L"Sites ainda podem identificar você. Esta aba não é o Tor Browser."
                    : vpn() ? L"Use o botão VPN para conferir a saída desta aba."
                            : L"Sites e redes ainda podem identificar você.",
                    0, note + 30, w, 23, 13, white);
            c.label(L"Downloads podem criar arquivos temporários antes da confirmação.", 0, note + 52, w, 23,
                    13, white);
        }
        else
        {
            c.label(L"Texto e links em Rust, sem scripts, imagens ou cookies.", 0, note + 6, w, 23, 14, ink,
                    true);
            c.label(L"F9 volta ao modo comum nesta aba.", 0, note + 30, w, 23, 13, white);
        }
    }
    if (special)
    {
        const float top = y + (compact ? 65.f : 78.f) + (privacy() ? 95.f : 73.f);
        const int action = privacy() ? PrivacyInfo : Alternate;
        hits.push_back({mid - 107, top, 214, 32, action});
        if (draw)
        {
            const bool hot = hover == action || (keyFocus == action && GetFocus() == panel);
            const C ink = privacy() ? 0xffd1b7ff : 0xff9df2da;
            c.box(mid - 107, top, 214, 32, 12, hot ? 0xff293759 : 0xff142039, hot ? white : ink);
            c.label(privacy() ? (compatible() ? L"Privacidade · Compatível"
                                 : balanced() ? L"Privacidade · Equilibrada"
                                              : L"Privacidade · Estrita")
                              : L"Sair da leitura   F9",
                    mid - 107, top, 214, 32, 14, ink, true);
        }
    }
    else
    {
        if (draw)
        {
            const float size = compact ? 34.f : 43.f;
            c.brand(mid - 37, titleY, size, intro.progress);
            const float tag = mid + size * 4.f - 18;
            c.box(tag, titleY - 11, 64, 23, 9, 0xe5111d33, 0x604f7196);
            c.label(VH_LABEL, tag, titleY - 12, 64, 24, 12, custom::highlight(custom::current.accent), true);
            if (custom::current.clock)
            {
                SYSTEMTIME now{};
                GetLocalTime(&now);
                wchar_t stamp[8]{};
                swprintf_s(stamp, L"%02d:%02d", now.wHour, now.wMinute);
                c.box(w - 96, 53, 80, 32, 13, 0xcf101829);
                c.label(stamp, w - 96, 53, 80, 32, 17, white, true);
            }
        }
        const float gap = compact ? 12.f : 16.f;
        const float pitch = std::min(138.f, (width + gap) * .25f);
        const float tile = pitch - gap;
        const float top = y + (compact ? 72.f : 80.f);
        const float height = compact ? 42.f : 46.f;
        for (int slot = 0; slot < 4; ++slot)
        {
            const int i = custom::current.tiles[slot];
            const int action = links[i];
            const float left = mid + (float(slot) - 1.5f) * pitch - tile * .5f;
            hits.push_back({left, top, tile, height, action});
            if (!draw || !c.visible(left - 3, top - 3, tile + 6, height + 6))
                continue;
            const bool hot = hover == action, focus = keyFocus == action && GetFocus() == panel;
            const C accent = i == 3 ? 0xff8de6cb : custom::highlight(custom::current.accent);
            if (custom::moving == action)
                c.box(left - 2, top - 2, tile + 4, height + 4, 15, 0xff101933, accent);
            else if (focus)
                c.box(left - 2, top - 2, tile + 4, height + 4, 15, 0xff101933, white);
            c.box(left, top, tile, height, 16, hot || focus ? 0xff2a4066 : 0xb8131f39,
                  hot || focus ? accent : 0x55799bd6);
            // Keep the icon's curves on the same subpixel grid across translated bands.
            const float iconX = left + (tile - 70) * .5f;
            c.shortcut(i, iconX, std::round((top + height * .5f) * 4.f) * .25f);
            c.label(sites[i], iconX + 19, top - 1, 66, height, 13, white, false, false, L"Segoe UI Semibold");
        }
        // Local actions stay independent of the four draggable site shortcuts.
        const float row = top + height + (compact ? 16.f : 21.f);
        const auto quick = [&](float left, float span, int action, const wchar_t *text) {
            hits.push_back({left, row, span, 34, action});
            if (!draw || !c.visible(left - 2, row - 2, span + 4, 38))
                return;
            const bool focus = keyFocus == action && GetFocus() == panel;
            const C ink = focus ? white : 0xffd0e1fc;
            const C fill = hover == action ? Horizon::mix(0xff17294c, 0xff304c78, hoverLevel) : 0xd6101e39;
            c.box(left, row, span, 34, 17, fill, focus ? white : 0x667996c1);
            const float a = left + 19, b = row + 17;
            if (action == Favorites)
            {
                c.line(a - 4, b + 6, a - 4, b - 6, ink);
                c.line(a - 4, b - 6, a + 4, b - 6, ink);
                c.line(a + 4, b - 6, a + 4, b + 6, ink);
                c.line(a + 4, b + 6, a, b + 3, ink);
                c.line(a, b + 3, a - 4, b + 6, ink);
            }
            else if (action == HomeTabs)
            {
                c.box(a - 6, b - 3, 10, 9, 2, 0xff142345, ink);
                c.line(a - 1, b - 6, a + 7, b - 6, ink);
                c.line(a + 7, b - 6, a + 7, b + 2, ink);
            }
            else
            {
                for (float k : {-1.f, 1.f})
                {
                    c.line(a - 6, b + k * 3, a + 6, b + k * 3, ink);
                    c.dot(a + k * 3, b + k * 3, 2.3f, ink);
                }
            }
            c.label(text, left + 33, row - 1, span - 36, 34, 13, ink, false, false);
        };
        quick(mid - 189, 104, Favorites, L"Favoritos");
        quick(mid - 71, 128, HomeTabs, L"Abas abertas");
        quick(mid + 71, 118, Customize, L"Personalizar");
    }
    const float notice = std::min(w - 24, 500.f);
    if (draw && c.visible(mid - notice / 2, h - 35, notice, 27))
        startNotice(c);
    hits.push_back({mid - notice / 2, h - 35, notice, 27, PrivacyInfo});
}
void Shell::startNotice(Canvas &c) const
{
    using namespace art;
    const float mid = w * .5f, notice = std::min(w - 24, 500.f);
    const bool focus = keyFocus == PrivacyInfo && GetFocus() == panel;
    if (focus)
        c.box(mid - notice / 2, h - 35, notice, 27, 8, 0xff152442, 0xffbed9ff);
    c.label(reader() ? L"A leitura usa HTTPS sem SmartScreen.   ·   Privacidade"
                     : L"O Microsoft Defender SmartScreen envia dados à Microsoft.   ·   Privacidade",
            mid - notice / 2, h - 35, notice, 27, 12, hover == PrivacyInfo ? white : 0xffc1d0ea);
}
#include "panels.hpp"
#include "menu.hpp"
#include "tabs.hpp"
#include "work.hpp"
#include "drop.hpp"

// Windows can report AltGr as Ctrl + Alt. Text input has priority over
// every command, including Ctrl+W on the Brazilian layout (AltGr+W = ?).
struct Modifiers
{
    bool ctrl = GetKeyState(VK_CONTROL) < 0;
    bool shift = GetKeyState(VK_SHIFT) < 0;
    bool alt = GetKeyState(VK_MENU) < 0;
    bool reserved =
        GetKeyState(VK_RMENU) < 0 || (alt && ctrl) || GetKeyState(VK_LWIN) < 0 || GetKeyState(VK_RWIN) < 0;
    bool plain() const
    {
        return !reserved && !alt && !ctrl && !shift;
    }
    bool control() const
    {
        return !reserved && !alt && ctrl && !shift;
    }
    int command(unsigned key) const
    {
        if (reserved)
            return 0;
        if (key == VK_ESCAPE && ui.drag.id)
        {
            ui.endDrag(false);
            return 80;
        }
        if (key == VK_F10 && shift && !ctrl && !alt)
            return Organize;
        if (alt)
            return shift             ? 0
                   : key == VK_LEFT  ? Back
                   : key == VK_RIGHT ? Forward
                   : key == 'D'      ? Address
                   : key == 'F'      ? Menu
                                     : 0;
        if (ctrl && shift)
        {
            switch (key)
            {
            case 'A':
                return ListTabs;
            case 'N':
                return Private;
            case 'O':
                return Favorites;
            case 'S':
                return Snapshot;
            case 'T':
                return ReopenTab;
            case VK_PRIOR:
                return MoveLeft;
            case VK_NEXT:
                return MoveRight;
            case 'D':
                return Dns;
            case 'B':
                return Protection;
            case 'L':
                return NewReader;
            case 'P':
                return Protect;
            case VK_TAB:
                return Prev;
            default:
                return 0;
            }
        }
        if (ctrl)
        {
            if (key >= '1' && key <= '8')
                return SelectTab + static_cast<int>(key - '1');
            switch (key)
            {
            case '9':
                return LastTab;
            case 'T':
                return New;
            case 'J':
                return Downloads;
            case 'D':
                return Bookmark;
            case 'P':
                return PrintPage;
            case VK_OEM_COMMA:
                return Settings;
            case 'W':
                return Close;
            case 'R':
                return Reload;
            case 'E':
            case 'K':
            case 'L':
                return Address;
            case VK_PRIOR:
                return Prev;
            case VK_NEXT:
            case VK_TAB:
                return Next;
            default:
                return 0;
            }
        }
        return shift ? 0 : key == VK_F5 ? Reload : key == VK_F6 ? Address : key == VK_F9 ? Alternate : 0;
    }
};

bool repeated(LPARAM keyData) noexcept
{
    return (keyData & (1L << 30)) != 0;
}

// VectraFlux: reuse one bitmap for sky, controls and mountains. Keep the
// gradient logo at its absolute origin: GDI+ rounds translated gradients
// differently even with a whole-pixel offset. Cut in the gap above search.
LONG homeRows()
{
    const LONG logo = ui.px(std::max(160.f, ui.brandY() + 35));
    // Fit the controls in two passes when possible, avoiding a short extra
    // pass through the mountains just to make room for the footer.
    const LONG controls = (ui.px(ui.y + 211) + 1) / 2;
    return std::max(logo, std::min<LONG>(controls, ui.px(ui.h) / 3));
}
bool paintHomeBands(HDC dc, const RECT &area)
{
    const LONG width = area.right - area.left;
    const LONG rows = std::min(homeRows(), area.bottom - area.top);
    art::FrameBuffer frame(dc, width, rows, true);
    if (!frame)
        return false;
    const LONG field = ui.px(ui.y - 6), shortcuts = ui.px(ui.y + 62);
    const LONG end = ui.px(ui.y + 211), notice = ui.px(ui.h - 38);
    for (LONG top = area.top; top < area.bottom;)
    {
        LONG bottom = std::min(top + rows, area.bottom);
        // Only shorten a band if it would split a control group.
        // Its last rows can already contain part of the landscape.
        if (bottom < area.bottom)
        {
            if (top < notice && bottom > notice)
                bottom = notice;
            else if (top < shortcuts && bottom > shortcuts && bottom < end)
                bottom = shortcuts;
            else if (top < field && bottom > field && bottom < shortcuts)
                bottom = field;
        }
        const RECT band{area.left, top, area.right, bottom};
        // Finish reading the previous strip before writing its pixels from the CPU.
        if (top != area.top && !GdiFlush())
            return false;
        ui.backdrop(frame.pixels, band);
        if (top < end)
        {
            Canvas canvas(frame.dc, ui.scale, area.left, top);
            ui.paint(canvas, band.bottom > ui.px(43));
        }
        else if (band.bottom > notice)
        {
            Canvas canvas(frame.dc, ui.scale, area.left, top);
            ui.startNotice(canvas);
        }
        if (!BitBlt(dc, area.left, top, width, band.bottom - top, frame.dc, 0, 0, SRCCOPY))
            return false;
        top = bottom;
    }
    return true;
}

// Windows merges damage from the previous and next hover targets. A jump
// from the toolbar to a shortcut can otherwise regenerate most of the sky.
// Split only across a clean gap, using the paint DC's actual clipping region.
bool paintSeparateTargets(HDC dc, const RECT &area)
{
    const LONG split = ui.px(43);
    if (area.top >= split || area.bottom <= ui.px(96))
        return false;
    const RECT gap{area.left, split, area.right, ui.px(96)};
    if (RectVisible(dc, &gap))
        return false;
    std::array<RECT, 2> parts{area, area};
    parts[0].bottom = split;
    parts[1].top = gap.bottom;
    for (auto &part : parts)
    {
        const int saved = SaveDC(dc);
        if (!saved)
            return false;
        const int clipped = IntersectClipRect(dc, part.left, part.top, part.right, part.bottom);
        const bool valid = clipped > NULLREGION && GetClipBox(dc, &part) > NULLREGION;
        if (!RestoreDC(dc, saved) || !valid)
            return false;
    }
    return paintHomeBands(dc, parts[0]) && paintHomeBands(dc, parts[1]);
}

// Bound transient DIB memory independently of window width. A small overlap
// keeps GDI+ path antialiasing outside the copied edges of each slice.
bool paintStrip(HDC dc, const RECT &area)
{
    constexpr LONG pad = 4;
    const LONG height = area.bottom - area.top;
    art::FrameBuffer frame(dc, stripSlice + 2 * pad, height, true);
    if (!frame)
        return false;
    for (LONG x = area.left; x < area.right; x += stripSlice)
    {
        const RECT part{x, area.top, std::min(x + stripSlice, area.right), area.bottom};
        if (!RectVisible(dc, &part))
            continue;
        {
            Canvas canvas(frame.dc, ui.scale, x - pad, area.top);
            // The final copy can be much narrower than the reusable DIB.
            // Cull labels and paths past its padded edge as well.
            canvas.clip.Width = std::min(canvas.clip.Width, float(part.right - x + 2 * pad) / ui.scale);
            ui.paint(canvas, false, ui.tabMotion.moving && ui.tabMotion.stationary.width ? dc : nullptr);
        }
        if (!BitBlt(dc, x, area.top, std::min(stripSlice, area.right - x), height, frame.dc, pad, 0, SRCCOPY))
            return false;
    }
    return true;
}

LRESULT CALLBACK panel_proc(HWND win, UINT msg, WPARAM wp, LPARAM lp, UINT_PTR, DWORD_PTR) noexcept
{
    try
    {
        switch (msg)
        {
        case WM_NCHITTEST:
            if (win == ui.panel && ui.rail.enabled)
            {
                // This child covers the client area. Return non-client points
                // to its owner, including Tao's DPI-aware top resize band.
                POINT p{GET_X_LPARAM(lp), GET_Y_LPARAM(lp)};
                if (ui.frameHit(lp) != HTCLIENT ||
                    (!IsZoomed(ui.root) && ScreenToClient(ui.root, &p) &&
                     p.y <= GetSystemMetricsForDpi(SM_CYFRAME, GetDpiForWindow(ui.root))))
                    return HTTRANSPARENT;
            }
            break;
        case WM_ERASEBKGND:
            return 1;
        case WM_KILLFOCUS:
            if (win == ui.sheet && ui.floating() && wp && GetForegroundWindow() == ui.root &&
                IsChild(ui.root, reinterpret_cast<HWND>(wp)))
                vh_action(DismissSheet);
            break;
        case WM_TIMER:
            if (win == ui.panel && wp == introTimer)
            {
                ui.advanceIntro(GetTickCount64());
                return 0;
            }
            if (win == ui.panel && wp == custom::minute)
            {
                custom::clockTimer(win,false);
                if (ui.home && !ui.privacy() && !ui.reader() && !ui.locked && !IsIconic(ui.root) && custom::current.clock)
                {
                    RECT area{ui.px(ui.w-100), ui.px(49), ui.px(ui.w), ui.px(90)};
                    InvalidateRect(win, &area, FALSE);
                    custom::clockTimer(win,true);
                }
                return 0;
            }
            if (win == ui.panel && (wp == dragTimer || wp == pairTimer))
            {
                if (wp == pairTimer)
                    ui.armPair();
                else
                    ui.advanceDrag(GetTickCount64());
                return 0;
            }
            if (wp == hoverTimer && win == ui.panel)
            {
                ui.advanceHover();
                return 0;
            }
            if (wp == sheetTimer && win == ui.sheet)
            {
                if (ui.floating() && ui.revealStart)
                    ui.advanceReveal();
                return 0;
            }
            if (wp == accentTimer)
            {
                ui.advanceAccent(GetTickCount64());
                return 0;
            }
            break;
        case WM_DESTROY:
            if (win == ui.sheet)
                ui.stopReveal();
            else
            {
                ui.stopIntro();
                ui.stopHover();
                ui.stopAccent();
                ui.endDrag(false);
                ui.stopLanding();
                revokeLinks(win);
            }
            break;
        case WM_PAINT: {
            art::PaintSession paint(win);
            const auto &ps = paint.ps;
            HDC dc = paint.dc;
            if (!dc)
                return 0;
            RECT r = ps.rcPaint;
            if (IsRectEmpty(&r))
                return 0;
            if (win == ui.sheet)
            {
                if (!ui.floating())
                    return 0;
                art::FrameBuffer layer(dc, r.right - r.left, r.bottom - r.top, true);
                {
                    Canvas c(layer ? layer.dc : dc, ui.scale, layer ? r.left : 0, layer ? r.top : 0);
                    if (layer)
                        c.g.Clear(0xff10192a);
                    ui.drawSheet(c);
                }
                if (layer &&
                    !BitBlt(dc, r.left, r.top, r.right - r.left, r.bottom - r.top, layer.dc, 0, 0, SRCCOPY))
                {
                    Canvas c(dc, ui.scale);
                    ui.drawSheet(c);
                }
                return 0;
            }
#ifndef VH_DEV
            // Consume once on the first visible frame, even when restoring a site.
            if (ui.intro.pending && IsWindowVisible(ui.root))
            {
                const bool foreground = GetForegroundWindow() == ui.root && !IsIconic(ui.root);
                ui.beginIntro(GetTickCount64(), foreground && ui.introAllowed());
            }
#endif
            if (ui.home && ui.page != 3 && !ui.locked && !ui.interrupted() && ui.w > 0 && ui.h > 0 &&
                (paintSeparateTargets(dc, r) || (r.bottom - r.top > homeRows() && paintHomeBands(dc, r))))
            {
                ui.restoreHover();
                return 0;
            }
            const bool drawHome = r.bottom > ui.px(43);
            if (!drawHome && !ui.locked && !ui.appBar() && r.top < ui.px(39) &&
                r.right - r.left > stripSlice && paintStrip(dc, r))
            {
                ui.restoreHover();
                return 0;
            }
            // Scrolling needs only the text. Hovering a toolbar control
            // shouldn't allocate a full-window bitmap or redraw the article.
            const int contentTop = ui.px(readingTop);
            if (ui.reading() && !ui.loading && ps.rcPaint.top >= contentTop)
            {
                ui.drawArticle(dc, r);
                return 0;
            }
            const bool barOnly = ui.reading() && ps.rcPaint.bottom <= contentTop;
            // The reader also uses GDI's client coordinates. All other
            // paints can use a small surface starting at the damaged pixel.
            if (ui.reading() && !barOnly)
                GetClientRect(win, &r);
            const auto draw = [&](HDC target, int left, int top, void *pixels) {
                {
                    ui.backdrop(pixels, r);
                    Canvas c(target, ui.scale, left, top);
                    // A complete tab switch rebuilds the hit map once. The following
                    // frames touch just the clear band underneath the active tab.
                    if (pixels && r.top >= ui.px(custom::current.lines == 2 ? 37.f : 39.f) &&
                        r.bottom <= ui.px(43))
                    {
                        if (const auto *hit = ui.selection();
                            hit && r.left >= ui.px(hit->x) && r.right <= ui.px(hit->x + hit->w))
                        {
                            c.g.Clear(Gdiplus::Color(ui.privacy() ? 0xff19152b : custom::base(custom::current.theme)));
                            ui.drawAccent(c, *hit);
                            return;
                        }
                    }
                    if (!pixels && ui.home && drawHome)
                        c.g.Clear(Gdiplus::Color(art::bar));
                    ui.paint(c, drawHome);
                }
                if (!barOnly)
                    ui.drawReader(target);
            };
            art::FrameBuffer frame(dc, r.right - r.left, r.bottom - r.top, true);
            bool copied = false;
            if (frame)
            {
                draw(frame.dc, r.left, r.top, frame.pixels);
                copied = BitBlt(dc, r.left, r.top, r.right - r.left, r.bottom - r.top, frame.dc, 0, 0,
                                SRCCOPY) != FALSE;
            }
            if (!copied)
                draw(dc, 0, 0, nullptr);
            ui.restoreHover();
            return 0;
        }
        case WM_KEYDOWN:
        case WM_SYSKEYDOWN: {
            const Modifiers mods;
            if (mods.reserved)
                break;
            if (int cmd = mods.command(static_cast<unsigned>(wp)))
            {
                if (!repeated(lp))
                    vh_action(cmd);
                return 0;
            }
            if (mods.alt)
                break;
            if (wp == VK_RETURN && repeated(lp))
                return 0;
            if (mods.control() && wp == VK_RETURN && (ui.readInput(5, VK_RETURN, 2) & 1))
                return 0;
            if (mods.ctrl)
                break;
            if (ui.readInput(5, static_cast<int>(wp), mods.shift) & 1)
                return 0;
            if (wp == VK_ESCAPE && !mods.shift)
                vh_action(Cancel);
            else if (wp == VK_TAB)
                ui.cycle(mods.shift);
            else if ((wp == VK_RETURN || wp == VK_SPACE) && !mods.shift)
            {
                if (!repeated(lp))
                    ui.activate(ui.locked ? Unlock : ui.keyFocus);
            }
            else if (wp == VK_UP || wp == VK_PRIOR)
                ui.step(-1);
            else if (wp == VK_DOWN || wp == VK_NEXT)
                ui.step(1);
            else
                break;
            return 0;
        }
        case WM_MOUSEWHEEL:
            if (ui.readInput(4, GET_WHEEL_DELTA_WPARAM(wp), 0) & 1)
                return 0;
            ui.step(GET_WHEEL_DELTA_WPARAM(wp) > 0 ? -1 : 1);
            return 0;
        case WM_COMMAND:
            if (HIWORD(wp) == EN_CHANGE && reinterpret_cast<HWND>(lp) == ui.edit && GetFocus() == ui.edit &&
                !ui.editing)
            {
                ui.editing = true;
                if (ui.home && !ui.privacy() && !ui.locked && !ui.page && GetWindowTextLength(ui.edit))
                    vh_action(PrepareLists);
            }
            if (HIWORD(wp) == EN_SETFOCUS || HIWORD(wp) == EN_KILLFOCUS)
            {
                if (HIWORD(wp) == EN_KILLFOCUS && reinterpret_cast<HWND>(lp) == ui.edit)
                {
                    // Switching applications is not a cancellation. Inside the
                    // browser a web page must regain its real address on blur.
                    if (ui.editing && (ui.privacy() || (!ui.leavingWindow && !ui.home)))
                    {
                        ui.editing = false;
                        vh_action(RestoreUrl);
                    }
                }
                if (HIWORD(wp) == EN_SETFOCUS && reinterpret_cast<HWND>(lp) == ui.edit)
                {
                    ui.invalidate(ui.keyFocus);
                    ui.keyFocus = 0;
                }
                if (reinterpret_cast<HWND>(lp) == ui.edit)
                    ui.invalidate(Address);
                else
                    ui.invalidate(Destination);
            }
            break;
        case WM_CTLCOLOREDIT:
            SetTextColor(reinterpret_cast<HDC>(wp), RGB(241, 245, 255));
            SetBkColor(reinterpret_cast<HDC>(wp), art::fieldBrush);
            return reinterpret_cast<LRESULT>(ui.brush);
        case WM_CAPTURECHANGED:
        case WM_CANCELMODE:
            if (win == ui.panel && custom::moving)
            {
                ui.invalidate(custom::moving);
                custom::moving = 0;
                if (GetCapture() == win)
                    ReleaseCapture();
            }
            if (win == ui.panel && ui.drag.id)
                ui.endDrag(false);
            break;
        case WM_RBUTTONUP:
            if (win == ui.panel && !ui.locked && !ui.page && !ui.appBar())
                ui.tabMenuAt(float(GET_X_LPARAM(lp)) / ui.scale, float(GET_Y_LPARAM(lp)) / ui.scale);
            return 0;
        case WM_MOUSELEAVE: {
            ui.readInput(1, -1, -1);
            // Crossing onto the child EDIT leaves the panel, but the pointer
            // is still inside the same address control.
            POINT cursor{};
            if (win == ui.panel && GetCursorPos(&cursor) && WindowFromPoint(cursor) == ui.edit)
                return 0;
            ui.changeHover(0);
            return 0;
        }
        case WM_MOUSEMOVE:
        case WM_LBUTTONDOWN:
        case WM_LBUTTONUP:
        case WM_MBUTTONDOWN:
        case WM_MBUTTONUP: {
            if (ui.drag.id && win == ui.panel)
            {
                if (msg == WM_MOUSEMOVE || msg == WM_LBUTTONUP)
                    ui.moveDrag(GET_X_LPARAM(lp), GET_Y_LPARAM(lp));
                if (msg == WM_LBUTTONUP)
                    ui.endDrag(true);
                else if (msg != WM_MOUSEMOVE)
                    ui.endDrag(false);
                return 0;
            }
            int action = ui.hit(float(GET_X_LPARAM(lp)) / ui.scale, float(GET_Y_LPARAM(lp)) / ui.scale,
                                win == ui.sheet);
            if (win == ui.panel && (custom::moving || custom::editor::dialog.win))
            {
                const bool editing = custom::editor::dialog.win && ui.home && !ui.privacy() &&
                                     !ui.reader() && !ui.page && !ui.locked;
                const auto target = std::find(links.begin(), links.end(), action);
                if (msg == WM_LBUTTONDOWN && editing && target != links.end())
                {
                    SetCapture(win);
                    if (GetCapture() == win)
                    {
                        custom::moving = action;
                        ui.pressed = 0;
                        ui.invalidate(action);
                    }
                    return 0;
                }
                if (custom::moving)
                {
                    if (msg == WM_MOUSEMOVE && editing)
                    {
                        ui.changeHover(action);
                        SetCursor(LoadCursor(nullptr, target == links.end() ? IDC_NO : IDC_SIZEALL));
                        return 0;
                    }
                    const auto source = std::find(links.begin(), links.end(), custom::moving);
                    const int from = std::exchange(custom::moving,0);
                    ReleaseCapture();
                    if (msg == WM_LBUTTONUP && editing && source != links.end() && target != links.end())
                    {
                        auto &order = custom::current.tiles;
                        std::iter_swap(std::find(order.begin(), order.end(), int(source-links.begin())),
                                       std::find(order.begin(), order.end(), int(target-links.begin())));
                        ui.invalidate(action);
                    }
                    ui.invalidate(from);
                    return 0;
                }
            }
            if (msg == WM_LBUTTONDOWN && win == ui.panel && ui.floating() && !action)
                vh_action(Cancel);
            int reading = 0;
            if (ui.reading() && !ui.page)
            {
                if (msg == WM_LBUTTONDOWN && GET_Y_LPARAM(lp) >= ui.px(readingTop))
                    SetFocus(win);
                const bool middle = msg == WM_MBUTTONDOWN || msg == WM_MBUTTONUP;
                const bool background = middle || (wp & MK_CONTROL);
                const bool down = msg == WM_LBUTTONDOWN || msg == WM_MBUTTONDOWN;
                const int event = msg == WM_MOUSEMOVE ? 1 : (background ? 6 : 2) + (down ? 0 : 1);
                reading = ui.readInput(event, GET_X_LPARAM(lp), GET_Y_LPARAM(lp));
            }
            if (msg == WM_MBUTTONDOWN)
                return 0;
            if (msg == WM_MOUSEMOVE)
            {
                ui.changeHover(action);
                TRACKMOUSEEVENT track{sizeof(track), TME_LEAVE, win, 0};
                TrackMouseEvent(&track);
                SetCursor(LoadCursor(nullptr, action || (reading & 4) ? IDC_HAND : IDC_ARROW));
            }
            else if (msg == WM_MBUTTONUP)
            {
                if (action >= SelectTab && action < Primary)
                    vh_action(action < CloseTab ? action + CloseTab - SelectTab : action);
            }
            else if (msg == WM_LBUTTONDOWN)
            {
                if (win == ui.panel && !ui.page && !ui.locked && !ui.appBar() &&
                    ((action >= SelectTab && action < CloseTab) ||
                     (action >= GroupHeader && action < GroupHeader + 128)))
                {
                    ui.beginDrag(action, GET_X_LPARAM(lp), GET_Y_LPARAM(lp));
                    return 0;
                }
                ui.pressed = action;
                ui.pressedId = ui.target(action);
            }
            else
            {
                if (action && ui.pressed == action && ui.target(action) == ui.pressedId)
                    ui.activate(action);
                ui.pressed = 0;
                ui.pressedId = 0;
            }
            return 0;
        }
        }
    }
    catch (...)
    {
        PostMessage(ui.root, WM_CLOSE, 0, 0);
        return 0;
    }
    return DefSubclassProc(win, msg, wp, lp);
}

LRESULT CALLBACK root_proc(HWND win, UINT msg, WPARAM wp, LPARAM lp, UINT_PTR, DWORD_PTR) noexcept
{
    if (ui.rail.enabled)
    {
        if (msg == WM_NCHITTEST)
        {
            const auto original = DefSubclassProc(win, msg, wp, lp);
            if (original >= HTLEFT && original <= HTBOTTOMRIGHT)
                return original;
            const auto part = ui.frameHit(lp);
            return part == HTCLIENT ? original : part;
        }
        if (ui.rail.handle(win, ui.panel, ui.scale, ui.w, msg, wp, lp))
            return 0;
    }
    if (msg == WM_MENUCHAR && popup::live)
        if (auto menu = popup::live->find(reinterpret_cast<HMENU>(lp)); menu && menu->brush)
            return menu->selectInitial(static_cast<wchar_t>(LOWORD(wp)));
    if (menuMessage(msg, lp))
        return TRUE;
    if (msg == WM_SETTINGCHANGE)
        ui.refreshMotion();
    if ((msg == WM_ACTIVATE && LOWORD(wp) == WA_INACTIVE) || msg == WM_SIZE || msg == WM_DPICHANGED ||
        (msg == WM_SHOWWINDOW && !wp))
    {
        ui.stopIntro();
        ui.stopHover();
        ui.stopAccent();
    }
#ifdef VH_DEV
    if (msg == WM_DISPLAYCHANGE)
        ShowWindow(win, SW_HIDE);
#endif
    if (msg == WM_ACTIVATE && LOWORD(wp) == WA_INACTIVE && ui.drag.id)
        ui.endDrag(false);
    if (msg == WM_ACTIVATE && LOWORD(wp) == WA_INACTIVE && ui.privacy() && !ui.locked)
    {
        // Cover before the deferred Tao event hides the WebView.
        ui.locked = true;
        ui.keyFocus = Unlock;
        ShowWindow(ui.edit, SW_HIDE);
        if (ui.destination)
            ShowWindow(ui.destination, SW_HIDE);
        SetWindowText(ui.edit, L"");
        SendMessage(ui.edit, EM_EMPTYUNDOBUFFER, 0, 0);
        ui.layout();
        UpdateWindow(ui.panel);
    }
    if (msg == WM_MOUSEWHEEL && (ui.readInput(4, GET_WHEEL_DELTA_WPARAM(wp), 0) & 1))
        return 0;
    if (msg == WM_MOUSEWHEEL && ui.page == 1)
    {
        ui.step(GET_WHEEL_DELTA_WPARAM(wp) > 0 ? -1 : 1);
        return 0;
    }
    // Tao delivers WM_SIZE as Resized. Posting Activity as well would
    // synchronise the entire browser twice for each resize.
    if (msg == WM_ACTIVATE)
        vh_action(Activity);
    if (msg == WM_SETFOCUS)
    {
        if (ui.editing && !ui.page && !ui.locked && IsWindowVisible(ui.edit))
        {
            SetFocus(ui.edit);
            return 0;
        }
        vh_action(FocusRoot);
    }
    return DefSubclassProc(win, msg, wp, lp);
}
} // namespace

extern "C" int vh_edit_group(int at, wchar_t *name, int *color, int rename) noexcept
{
    if (!name || !color || ui.locked || *color < 0 || *color >= 6 || at < 0 || at >= int(ui.tabs.size()))
        return -1;
    GroupEditor editor{name, color, rename != 0, at};
    return int(DialogBoxParam(GetModuleHandle(nullptr), MAKEINTRESOURCE(motionAllowed() ? 203 : 200), ui.root,
                              groupProc, reinterpret_cast<LPARAM>(&editor)));
}
extern "C" int vh_refresh_order(int index, std::uint64_t id) noexcept
{
    if (index < 0 || index >= int(ui.tabs.size()) || ui.tabs[index].id != id || ui.locked || ui.page)
        return 0;
    try
    {
        const float oldDns = ui.dnsLeft();
        if (ui.orderDirty)
            ui.project();
        ui.active = index;
        if (ui.landing.id)
            ui.advanceDrag(GetTickCount64());
        RECT strip{ui.px(42), 0, ui.px(oldDns == ui.dnsLeft() ? oldDns : ui.w), ui.px(43)};
        return InvalidateRect(ui.panel, &strip, FALSE) != FALSE;
    }
    catch (...)
    {
        return 0;
    }
}
extern "C" int vh_swap_tabs(int a, int b) noexcept
{
    if (a < 0 || b < 0 || a >= int(ui.tabs.size()) || b >= int(ui.tabs.size()))
        return 0;
    ui.appendOnly = false;
    if (!ui.orderDirty)
        ui.resetTargets();
    ui.stopAccent();
    ui.tabMotion.pending = false;
    ui.orderDirty = true;
    std::swap(ui.tabs[a], ui.tabs[b]);
    return 1;
}
extern "C" int vh_group(int index, int id, const wchar_t *name, int color, int collapsed) noexcept
{
    if (index < 0 || index >= int(ui.tabs.size()) || id < 0 || id > 128 || (id && !name) || color < 0 ||
        color >= int(groupColors.size()))
        return 0;
    try
    {
        auto &group = ui.tabs[index].group;
        if (id)
            group = std::make_unique<GroupInfo>(GroupInfo{id, color, collapsed != 0, name});
        else
            group.reset();
        ui.orderDirty = true;
        return 1;
    }
    catch (...)
    {
        return 0;
    }
}

extern "C" int vh_key(unsigned key) noexcept
{
    return Modifiers{}.command(key);
}
extern "C" int vh_queue_modifier() noexcept
{
    return Modifiers{}.control();
}
namespace
{
// Let EDIT find the same boundary it uses for Ctrl+Left/Right, including
// the active keyboard layout. Replace once so Ctrl+Z restores the edit.
void eraseWord(HWND win, bool backwards) noexcept
{
    DWORD start{}, end{};
    SendMessage(win, EM_GETSEL, reinterpret_cast<WPARAM>(&start), reinterpret_cast<LPARAM>(&end));
    if (start == end)
    {
        SendMessage(win, WM_KEYDOWN, backwards ? VK_LEFT : VK_RIGHT, 1);
        DWORD boundary{};
        SendMessage(win, EM_GETSEL, reinterpret_cast<WPARAM>(&boundary), 0);
        if (boundary == start)
            return;
        SendMessage(win, EM_SETSEL, std::min(start, boundary), std::max(start, boundary));
    }
    SendMessage(win, EM_REPLACESEL, TRUE, reinterpret_cast<LPARAM>(L""));
}

LRESULT CALLBACK edit_proc(HWND win, UINT msg, WPARAM wp, LPARAM lp, UINT_PTR, DWORD_PTR) noexcept
{
    if (win == ui.edit && msg == WM_MOUSEMOVE && !(wp & MK_LBUTTON))
    {
        TRACKMOUSEEVENT track{sizeof(track), TME_LEAVE, win, 0};
        if (TrackMouseEvent(&track))
            ui.changeHover(Address);
    }
    if (win == ui.edit && msg == WM_MOUSELEAVE && ui.hover == Address)
    {
        POINT cursor{};
        if (!GetCursorPos(&cursor) || WindowFromPoint(cursor) != ui.panel ||
            !ScreenToClient(ui.panel, &cursor) ||
            ui.hit(float(cursor.x) / ui.scale, float(cursor.y) / ui.scale) != Address)
            ui.changeHover(0);
    }
    // EDIT may repaint synchronously before notifying the parent of a focus change.
    if (msg == WM_SETFOCUS)
        ui.focusedField = win;
    else if ((msg == WM_KILLFOCUS || msg == WM_NCDESTROY) && ui.focusedField == win)
        ui.focusedField = nullptr;
    if (ui.privacy() && (msg == WM_COPY || msg == WM_CUT || msg == WM_CONTEXTMENU))
        return 0;
    if (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN)
    {
        const Modifiers mods;
        int cmd = mods.command(static_cast<unsigned>(wp));
        if (!mods.reserved && !mods.alt)
        {
            if (mods.control() && (wp == VK_BACK || wp == VK_DELETE))
            {
                eraseWord(win, wp == VK_BACK);
                return 0;
            }
            if (ui.privacy() && ((mods.ctrl && (wp == 'C' || wp == 'X' || wp == VK_INSERT)) ||
                                 (mods.shift && wp == VK_DELETE)))
                return 0;
            if (wp == VK_RETURN && mods.plain())
                cmd = win == ui.destination ? ConfirmFile : Submit;
            if (wp == VK_RETURN && mods.control() && win == ui.edit && !ui.privacy() && !ui.reader())
                cmd = Defer;
            if (win == ui.destination && wp == VK_TAB && !mods.ctrl)
            {
                SetFocus(ui.panel);
                ui.keyFocus = Destination;
                ui.cycle(mods.shift);
                return 0;
            }
            if (win == ui.edit && wp == VK_TAB && !mods.ctrl && ui.home && !ui.page && !ui.locked)
            {
                ui.keyFocus = Address;
                ui.cycle(mods.shift);
                return 0;
            }
            if (wp == VK_ESCAPE && mods.plain())
                cmd = Cancel;
            if (wp == 'A' && mods.control())
            {
                SendMessage(win, EM_SETSEL, 0, -1);
                return 0;
            }
        }
        if (cmd)
        {
            if (!repeated(lp))
                vh_action(cmd);
            return 0;
        }
    }
    // TranslateMessage may already have queued the control character.
    if (msg == WM_CHAR && (wp == 0x7f || (wp == VK_BACK && Modifiers{}.control())))
        return 0;
    if (msg == WM_CHAR && ui.privacy() && (wp == 3 || wp == 24))
        return 0;
    if (msg == WM_CHAR && wp < 32 && wp != VK_BACK && wp != 3 && wp != 22 && wp != 24 && wp != 26)
        return 0;
    // EDIT repaints just its text line while typing. Never overlay a centred
    // hint on that line: descenders can extend beyond it at fractional DPI.
    if (msg == WM_PAINT && ui.focusedField != win && GetFocus() != win && !GetWindowTextLength(win))
    {
        art::PaintSession paint(win);
        HDC dc = paint.dc;
        if (!dc)
            return 0;
        FillRect(dc, &paint.ps.rcPaint, ui.brush);
        RECT r{};
        SendMessage(win, EM_GETRECT, 0, reinterpret_cast<LPARAM>(&r));
        auto old = SelectObject(dc, ui.font);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, RGB(170, 182, 210));
        r.left = ui.px(2);
        DrawText(dc,
                 win == ui.destination ? L"Pasta e nome do arquivo"
                 : ui.reader()         ? L"Digite ou cole o endereço do artigo"
                 : ui.privacy()        ? L"Pesquisar no Google ou digitar HTTPS"
                                       : L"Pesquisar no Google ou digitar endereço",
                 -1, &r, DT_SINGLELINE | DT_TOP | DT_END_ELLIPSIS);
        if (old && old != HGDI_ERROR)
            SelectObject(dc, old);
        return 0;
    }
    const bool blur = win == ui.edit && msg == WM_KILLFOCUS;
    if (blur)
    {
        const HWND next = reinterpret_cast<HWND>(wp);
        ui.leavingWindow = !next || next == ui.root || !IsChild(ui.root, next);
    }
    auto result = DefSubclassProc(win, msg, wp, lp);
    if (blur)
        ui.leavingWindow = false;
    if ((msg == WM_KILLFOCUS || msg == WM_SETFOCUS) && !GetWindowTextLength(win))
        RedrawWindow(win, nullptr, nullptr, RDW_INVALIDATE | RDW_ERASE | RDW_UPDATENOW);
    return result;
}
} // namespace

extern "C" int vh_customize() noexcept
{
    try {return !ui.privacy() && !ui.locked && custom::open(ui.root);}
    catch (...) { return 0; }
}
extern "C" int vh_init(HWND root, int integrated) noexcept
{
    ui.root = root;
    ui.rail.enabled = integrated != 0;
    custom::load();
    ui.refreshMotion();
    Gdiplus::GdiplusStartupInput input;
    if (Gdiplus::GdiplusStartup(&ui.token, &input, nullptr) != Gdiplus::Ok)
        return 0;
    ui.brush = CreateSolidBrush(art::fieldBrush);
    try
    {
        ui.hits.reserve(48);
        ui.sheetHits.reserve(16);
    }
    catch (...)
    {
        return 0;
    }
    ui.panel = CreateWindowEx(0, L"STATIC", L"", WS_CHILD | WS_CLIPSIBLINGS | WS_CLIPCHILDREN | SS_NOTIFY, 0,
                              0, 0, 0, root, nullptr, nullptr, nullptr);
    ui.sheet = CreateWindowEx(0, L"STATIC", L"", WS_CHILD | WS_CLIPSIBLINGS | SS_NOTIFY, 0, 0, 0, 0, root,
                              nullptr, nullptr, nullptr);
    if (!ui.panel || !ui.brush || !ui.sheet || !SetWindowSubclass(ui.sheet, panel_proc, 1, 0))
        return 0;
    ui.edit = CreateWindowEx(0, L"EDIT", L"", WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL, 0, 0, 0, 0,
                             ui.panel, nullptr, nullptr, nullptr);
    if (!ui.edit || !SetWindowSubclass(ui.panel, panel_proc, 1, 0) ||
        !SetWindowSubclass(ui.edit, edit_proc, 1, 0) || !SetWindowSubclass(root, root_proc, 1, 0))
        return 0;
    SendMessage(ui.edit, EM_SETLIMITTEXT, 16384, 0);
    registerLinks(ui.panel);
    custom::caption();
    ShowWindow(ui.panel, SW_SHOWNOACTIVATE);
    return 1;
}
extern "C" void vh_done() noexcept
{
    custom::shutdown();
    custom::clockTimer(ui.panel,false);
    custom::updateImage(false);
    if (IsWindow(ui.root))
        RemoveWindowSubclass(ui.root, root_proc, 1);
    if (IsWindow(ui.panel))
        DestroyWindow(ui.panel);
    if (IsWindow(ui.sheet))
        DestroyWindow(ui.sheet);
    if (ui.font)
        DeleteObject(ui.font);
    if (ui.brush)
        DeleteObject(ui.brush);
    if (ui.token)
    {
        art::fonts.release();
        Gdiplus::GdiplusShutdown(ui.token);
    }
}
// WebView2 re-encodes site artwork. Only accept bounded PNGs and keep a small
// premultiplied copy, never the borrowed COM stream or a GDI handle.
extern "C" int vh_decode_icon(IStream *stream, std::uint32_t *out) noexcept
{
    if (!stream || !out || !ui.token)
        return 0;
    try
    {
        STATSTG stat{};
        std::array<BYTE, 24> headerBytes{};
        ULONG read{};
        if (FAILED(stream->Stat(&stat, STATFLAG_NONAME)) || stat.cbSize.QuadPart > 512 * 1024 ||
            FAILED(stream->Seek({}, STREAM_SEEK_SET, nullptr)) ||
            FAILED(stream->Read(headerBytes.data(), 24, &read)) || read != 24 ||
            std::memcmp(headerBytes.data(), "\x89PNG\r\n\x1a\n\0\0\0\rIHDR", 16) != 0 ||
            FAILED(stream->Seek({}, STREAM_SEEK_SET, nullptr)))
            return 0;
        for (int i : {16, 20})
        {
            const unsigned dim = headerBytes[i + 2] * 256u + headerBytes[i + 3];
            if (headerBytes[i] || headerBytes[i + 1] || !dim || dim > 512)
                return 0;
        }
        Gdiplus::Bitmap source(stream, FALSE);
        if (source.GetLastStatus() != Gdiplus::Ok)
            return 0;
        Gdiplus::Bitmap thumbnail(20, 20, 80, PixelFormat32bppPARGB, reinterpret_cast<BYTE *>(out));
        Gdiplus::Graphics graphics(&thumbnail);
        return graphics.SetInterpolationMode(Gdiplus::InterpolationModeHighQualityBicubic) == Gdiplus::Ok &&
               graphics.DrawImage(&source, 0, 0, 20, 20) == Gdiplus::Ok;
    }
    catch (...)
    {
        return 0;
    }
}
extern "C" void vh_icon(int index, const std::uint32_t *pixels) noexcept
{
    if (index < 0 || static_cast<size_t>(index) >= ui.tabs.size())
        return;
    auto &tab = ui.tabs[index];
    if (!pixels || (tab.flags & 4))
    {
        if (!tab.icon)
            return;
        tab.icon.reset();
    }
    else
    {
        if (!tab.icon)
            tab.icon.reset(new (std::nothrow) IconPixels{});
        if (!tab.icon)
            return;
        std::copy_n(pixels, tab.icon->size(), tab.icon->data());
    }
    if (!ui.locked)
        ui.invalidate(SelectTab + index);
}
extern "C" int vh_tab_count(int count, int removed) noexcept
{
    if (count < 1 || count > 128)
        return 0;
    try
    {
        const int old = static_cast<int>(ui.tabs.size());
        if (removed < -1 || removed >= old || (removed >= 0 && count != old - 1))
            return 0;
        ui.appendOnly = count == old + 1 && ui.active == old - 1 && ui.selection() &&
                        !ui.groups && !ui.pinCount && !ui.orderDirty && !ui.stripChanged &&
                        !ui.tabMotion.running && !ui.drag.id && !ui.landing.id;
        ui.stopLanding();
        if (ui.drag.id)
            ui.endDrag(false);
        ui.rememberStrip(removed, count == old + 1 ? old : -1);
        const float oldDns = ui.dnsLeft();
        ui.orderDirty = true;
        if (removed >= 0)
            ui.tabs.erase(ui.tabs.begin() + removed);
        else
            ui.tabs.resize(static_cast<size_t>(count));
        ui.toolsChanged |= oldDns != ui.dnsLeft();
        ui.resetTargets();
        return 1;
    }
    catch (...)
    {
        return 0;
    }
}
extern "C" int vh_tab(int index, const wchar_t *title, int flags, std::uint64_t id) noexcept
{
    if (index < 0 || static_cast<size_t>(index) >= ui.tabs.size() || (!title && ui.tabs[index].id != id))
        return 0;
    try
    {
        ui.stripChanged = true;
        if (index != int(ui.tabs.size()) - 1)
            ui.appendOnly = false;
        auto &tab = ui.tabs[index];
        if (title)
            tab.title = title;
        if (index == ui.active && ((tab.flags ^ flags) & (2 | 4 | 8 | 256 | 4096)))
            ui.toolsChanged = true;
        if ((tab.flags ^ flags) & pinnedTab)
        {
            ui.resetTargets();
            ui.stopAccent();
            ui.tabMotion.pending = false;
            ui.orderDirty = true;
        }
        tab.id = id;
        tab.flags = flags;
        return 1;
    }
    catch (...)
    {
        return 0;
    }
}
extern "C" int vh_update_tab(int index, const wchar_t *title, int flags, std::uint64_t id) noexcept
{
    if (index < 0 || static_cast<size_t>(index) >= ui.tabs.size())
        return 0;
    auto &tab = ui.tabs[index];
    // Parking a background page only changes its icon. Never use the fast
    // path for a privacy, protection or active engine transition.
    const int local = soundFlags | popup::canSave | popup::canPair |
                      (index == ui.active ? 1 : 1 | 64 | popup::canDuplicate);
    if ((tab.flags ^ flags) & ~local || (!title && tab.id != id))
        return 0;
    try
    {
        if (title)
            tab.title = title;
        tab.id = id;
        tab.flags = flags;
        if (!ui.locked)
            ui.invalidate(SelectTab + index);
        return 1;
    }
    catch (...)
    {
        return 0;
    }
}
#ifdef VH_DEV
extern "C" int vh_test_overlay(int visible) noexcept
{
    const auto style = GetWindowLongPtr(ui.sheet, GWL_EXSTYLE);
    if (!visible)
        return !IsWindowVisible(ui.sheet) && !(style & WS_EX_LAYERED);
    BYTE alpha{};
    DWORD flags{};
    POINT point{ui.px(ui.sheetLeft + 30), ui.px(ui.sheetTop + 30)};
    return IsWindowVisible(ui.sheet) && GetLayeredWindowAttributes(ui.sheet, nullptr, &alpha, &flags) &&
           (flags & LWA_ALPHA) && alpha == 255 &&
           ChildWindowFromPointEx(ui.root, point, CWP_SKIPINVISIBLE | CWP_SKIPTRANSPARENT) == ui.sheet;
}
extern "C" int vh_test_shield() noexcept
{
    if (ui.page || ui.locked || !UpdateWindow(ui.panel))
        return 0;
    if (ui.hit(ui.x + 20, ui.y + 17) != SiteControls || ui.hit(ui.x + 39, ui.y + 17) != Address)
        return 0;
    const auto shield = std::find_if(ui.hits.begin(), ui.hits.end(), [](const Hit &hit) {
        return hit.action == Protection;
    });
    if (shield == ui.hits.end() || shield->x + shield->w > ui.toolEdge())
        return 0;
    const auto at = MAKELPARAM(ui.px(shield->x + shield->w / 2), ui.px(21));
    SendMessage(ui.panel, WM_MOUSEMOVE, 0, at);
    SendMessage(ui.panel, WM_LBUTTONDOWN, MK_LBUTTON, at);
    SendMessage(ui.panel, WM_LBUTTONUP, 0, at);
    return 1;
}
// These messages go only to our own empty test EDIT. SetKeyboardState
// changes this thread's table, never the user's active input queue.
extern "C" int vh_test_edit() noexcept
{
    if (!ui.home || ui.locked || ui.page || GetWindowTextLength(ui.edit))
        return 0;
    BYTE saved[256]{}, state[256]{};
    if (!GetKeyboardState(saved))
        return 0;
    state[VK_CONTROL] = state[VK_LCONTROL] = state[VK_MENU] = state[VK_RMENU] = 0x80;
    if (!SetKeyboardState(state))
        return 0;
    SendMessage(ui.edit, WM_CHAR, L'a', 1);
    SendMessage(ui.edit, WM_KEYDOWN, 'A', 1);
    SendMessage(ui.edit, WM_SYSKEYDOWN, 'W', 1);
    SendMessage(ui.edit, WM_CHAR, L'?', 1);
    // Simulate EDIT losing focus to another application without activating a test window.
    bool draft = true;
    if (!ui.privacy())
    {
        ui.editing = true;
        SendMessage(ui.edit, WM_KILLFOCUS, 0, 0);
        draft = ui.editing;
        ui.editing = false;
    }
    state[VK_MENU] = state[VK_RMENU] = 0;
    const bool ctrl = SetKeyboardState(state) != FALSE;
    if (ctrl)
        SendMessage(ui.edit, WM_KEYDOWN, 'W', (1L << 30) | 1);
    wchar_t text[8]{};
    const bool valid = GetWindowText(ui.edit, text, 8) == 2 && std::wstring_view(text) == L"a?";
    const auto checkWord = [](int start, int end, int key, std::wstring_view expected) {
        constexpr auto phrase = L"água café";
        SetWindowText(ui.edit, phrase);
        SendMessage(ui.edit, EM_SETSEL, start, end);
        SendMessage(ui.edit, WM_KEYDOWN, key, 1);
        if (key == VK_BACK)
            SendMessage(ui.edit, WM_CHAR, 0x7f, 1);
        wchar_t value[24]{};
        GetWindowText(ui.edit, value, 24);
        if (value != expected)
            return false;
        if (expected == phrase)
            return true;
        SendMessage(ui.edit, WM_UNDO, 0, 0);
        GetWindowText(ui.edit, value, 24);
        return std::wstring_view(value) == phrase;
    };
    const bool words = ctrl && checkWord(9, 9, VK_BACK, L"água ") && checkWord(2, 7, VK_BACK, L"ágfé") &&
                       checkWord(0, 0, VK_BACK, L"água café") && checkWord(5, 5, VK_DELETE, L"água ");
    const bool restored = SetKeyboardState(saved) != FALSE;
    SetWindowText(ui.edit, L"");
    SendMessage(ui.edit, EM_EMPTYUNDOBUFFER, 0, 0);
    return ctrl && restored && valid && draft && words;
}
extern "C" int vh_tab_matches(int index, const wchar_t *title, int flags) noexcept
{
    return index >= 0 && static_cast<size_t>(index) < ui.tabs.size() && ui.tabs[index].flags == flags &&
           ui.tabs[index].title == title;
}
#endif
extern "C" int vh_dns(int selected, int system, int confirmation, int enabled, int waiting,
                      const wchar_t *status, const wchar_t *details) noexcept
{
    try
    {
        if ((system != 0) != ui.dnsWindows || confirmation != ui.dnsConfirmation ||
            (enabled != 0) != ui.dnsEnabled)
        {
            ui.sheetHits.clear();
            ui.pressed = ui.keyFocus = 0;
        }
        ui.toolsChanged |=
            ui.dnsSelected != selected || ui.dnsWindows != (system != 0) || ui.dnsWaiting != (waiting != 0);
        ui.dnsSelected = selected;
        ui.dnsWindows = system != 0;
        ui.dnsEnabled = enabled != 0;
        ui.dnsWaiting = waiting != 0;
        ui.dnsConfirmation = confirmation;
        ui.dnsStatus = status;
        ui.dnsDetails = details;
        return 1;
    }
    catch (...)
    {
        return 0;
    }
}
extern "C" int vh_panel(int kind, const wchar_t *status, unsigned blocked, int paused, unsigned count,
                        int pending, int privateLevel, int restoreTabs) noexcept
{
    try
    {
        ui.rows.clear();
        if (ui.page != kind)
        {
            ui.invalidate(ui.hover);
            ui.invalidate(ui.keyFocus);
            ui.stopHover();
            ui.stopReveal();
            ui.reveal = kind != 0 && kind != 3;
            ui.sheetHits.clear();
            ui.pressed = 0;
            ui.pressedId = 0;
            ui.keyFocus = ui.scroll = ui.hover = 0;
            ui.hits.clear();
        }
        if (kind != 3 && ui.destination)
        {
            SetWindowText(ui.destination, L"");
            SendMessage(ui.destination, EM_EMPTYUNDOBUFFER, 0, 0);
            DestroyWindow(ui.destination);
            ui.destination = nullptr;
        }
        if (ui.home && ui.privacy() && ui.privateLevel != privateLevel)
            ui.invalidate(PrivacyInfo);
        ui.toolsChanged |= ui.page != kind || ui.blocked != blocked || ui.paused != (paused != 0) ||
                           ui.downloads != count || ui.pending != (pending != 0);
        ui.privateLevel = privateLevel;
        ui.restoreTabs = restoreTabs != 0;
        ui.page = kind;
        ui.listStatus = status;
        ui.blocked = blocked;
        ui.paused = paused != 0;
        ui.downloads = count;
        // A download prompt can change compactMode during an animation.
        if (ui.pending != (pending != 0))
            ui.tabMotion.stationary = {};
        ui.pending = pending != 0;
        return 1;
    }
    catch (...)
    {
        return 0;
    }
}
extern "C" int vh_row(const DownloadRow *row) noexcept
{
    try
    {
        ui.rows.push_back({row->id, row->name, row->detail, row->primary, row->secondary, row->progress,
                           (row->flags & 1) != 0, (row->flags & 2) != 0});
        return 1;
    }
    catch (...)
    {
        return 0;
    }
}
extern "C" int vh_progress(std::uint64_t id, int progress, const wchar_t *detail) noexcept
{
    if (ui.page != 1 || !ui.sheet || !detail)
        return 0;
    try
    {
        for (auto &row : ui.rows)
        {
            if (row.id != id)
                continue;
            if (row.pending || row.progress == 100 || row.primary.empty())
                return 0;
            if (row.progress != progress || row.detail != detail)
            {
                row.detail = detail;
                row.progress = progress;
                InvalidateRect(ui.sheet, nullptr, FALSE);
            }
            return 1;
        }
    }
    catch (...)
    {
        return 0;
    }
    return 0;
}
extern "C" void vh_update_notice(const wchar_t *version, int installed, int selected) noexcept
{
    if (!version || wcsnlen_s(version, std::size(ui.updateVersion)) >= std::size(ui.updateVersion))
        return;
    wcscpy_s(ui.updateVersion, version);
    ui.installedCopy = installed != 0;
    ui.updateSelected = selected != 0;
    ui.invalidate(Menu);
}
extern "C" void vh_update_status(const wchar_t *message, int busy) noexcept
{
    if (!message || wcsnlen_s(message, std::size(ui.updateStatus)) >= std::size(ui.updateStatus))
        return;
    wcscpy_s(ui.updateStatus, message);
    ui.checkingUpdate = busy != 0;
    if (ui.page == 6 && ui.sheet)
        InvalidateRect(ui.sheet, nullptr, FALSE);
}
extern "C" void vh_counter(unsigned count) noexcept
{
    ui.blocked = count;
    if (ui.locked || ui.appBar())
        return;
    if (ui.page == 2)
        InvalidateRect(ui.sheet, nullptr, FALSE);
    else
    {
        RECT r{ui.px(ui.toolEdge() - 112), 0, ui.px(ui.toolEdge() - 45), ui.px(43)};
        InvalidateRect(ui.panel, &r, FALSE);
    }
}
namespace
{
bool canReleaseGuard() noexcept
{
    return ui.panel && !ui.locked && !ui.addressFailed && !IsIconic(ui.root) && !ui.tabs.empty() &&
           std::none_of(ui.tabs.begin(), ui.tabs.end(), [](const Tab &tab) { return (tab.flags & 4) != 0; });
}
} // namespace
extern "C" int vh_guard(int enabled) noexcept
{
    if (enabled)
    {
        BOOL composed = FALSE;
        if (FAILED(DwmIsCompositionEnabled(&composed)) || !composed)
            return 0;
    }
    else
    {
        if (!canReleaseGuard() ||
            !RedrawWindow(ui.panel, nullptr, nullptr, RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN) ||
            FAILED(DwmFlush()))
            return 0;
    }
    if (!SetWindowDisplayAffinity(ui.root, enabled ? WDA_EXCLUDEFROMCAPTURE : WDA_NONE))
        return 0;
    ui.guarded = enabled != 0;
    return 1;
}
extern "C" int vh_set_path(const wchar_t *text) noexcept
{
    if (!ui.privacy() || ui.locked || !text)
        return 0;
    if (!ui.destination)
    {
        HWND box = CreateWindowEx(0, L"EDIT", L"", WS_CHILD | WS_TABSTOP | ES_AUTOHSCROLL, 0, 0, 0, 0,
                                  ui.panel, nullptr, nullptr, nullptr);
        if (!box)
            return 0;
        if (!SetWindowSubclass(box, edit_proc, 1, 0))
        {
            DestroyWindow(box);
            return 0;
        }
        SendMessage(box, EM_SETLIMITTEXT, 1023, 0);
        ui.destination = box;
    }
    if (!SetWindowText(ui.destination, text))
        return 0;
    SendMessage(ui.destination, EM_EMPTYUNDOBUFFER, 0, 0);
    SendMessage(ui.destination, EM_SETSEL, 0, -1);
    return 1;
}
extern "C" int vh_path(wchar_t *out, int capacity) noexcept
{
    if (ui.page != 3 || !ui.privacy() || ui.locked || !ui.destination ||
        GetWindowTextLength(ui.destination) >= capacity)
        return -1;
    return GetWindowText(ui.destination, out, capacity);
}
extern "C" int vh_locked() noexcept
{
    return ui.locked;
}
extern "C" int vh_editing() noexcept
{
    return ui.editing;
}
extern "C" void vh_unlock() noexcept
{
    ui.locked = false;
    ui.keyFocus = 0;
    ui.hits.clear();
}
extern "C" void vh_focus_panel() noexcept
{
    SetFocus(ui.floating()                                  ? ui.sheet
             : ui.page == 3 && ui.destination && !ui.locked ? ui.destination
                                                            : ui.panel);
}
#ifndef VH_DEV
extern "C" int vh_confirm() noexcept
{
    return MessageBox(ui.root, L"Há downloads aguardando ou em andamento. Cancelar e fechar?",
                      L"VectraHorizon", MB_ICONWARNING | MB_YESNO | MB_DEFBUTTON2) == IDYES;
}
#endif
extern "C" void vh_zoom(int percent) noexcept
{
    if (ui.zoom != percent)
    {
        ui.zoom = percent;
        ui.invalidate(ResetZoom);
    }
}
extern "C" int vh_show(int index, int home, int loading, int mode, int readable, const wchar_t *url,
                       const wchar_t *site) noexcept
{
    const size_t length = site ? wcsnlen_s(site, std::size(ui.site)) : 0;
    if (length >= std::size(ui.site))
        return 0;
    const bool selected = ui.active != index;
    const bool sameStart = ui.home && home && !ui.page && !ui.locked && !ui.guarded &&
                           !ui.toolsChanged && ui.mode == mode;
    const bool sameWeb = selected && !home && !site && url && ui.mode == mode &&
                         ui.sameWebBar(index, loading != 0, readable != 0);
    const bool tabsOnly = sameWeb || (sameStart && (selected || ui.orderDirty || ui.stripChanged));
    // Partial selection is only safe with the same geometry and unchanged
    // controls. Pending animations and structural changes need a fresh strip.
    int previousTab = -1;
    if (selected && (sameStart || sameWeb) && !ui.groups &&
        !ui.orderDirty && !ui.stripChanged && !ui.tabMotion.running && ui.active >= 0 &&
        ui.active < int(ui.tabs.size()) && index >= 0 && index < int(ui.tabs.size()) && !ui.hits.empty())
    {
        const auto layout = ui.stripLayout();
        const auto next = ui.stripLayout(index);
        if (layout.first == next.first && layout.shown == next.shown && layout.width == next.width)
            previousTab = ui.active;
    }
    if (ui.orderDirty)
    {
        try
        {
            ui.project();
        }
        catch (...)
        {
            return 0;
        }
    }
    if (selected && !ui.tabMotion.pending)
        ui.rememberStrip(-1, -1);
    bool changed = selected || ui.home != (home != 0) || bool(ui.site[0]) != bool(length);
    if (length)
        std::copy_n(site, length, ui.site);
    ui.site[length] = L'\0';
    ui.active = index;
    if (!ui.privacy())
        ui.locked = false;
    ui.home = home != 0;
    ui.loading = loading != 0;
    ui.readable = readable != 0;
    ui.mode = mode;
    if (url || ui.locked || ui.addressFailed)
    {
        // SetWindowText synchronously sends EN_CHANGE. Ignore this edit.
        ui.editing = true;
        ui.addressFailed = !SetWindowText(ui.edit, ui.locked || !url ? L"" : url);
        SendMessage(ui.edit, EM_SETSEL, 0, 0);
        SendMessage(ui.edit, EM_EMPTYUNDOBUFFER, 0, 0);
        ui.editing = false;
        if (ui.addressFailed)
        {
            ShowWindow(ui.edit, SW_HIDE);
            ui.lastLayout = decltype(ui)::Layout::Other;
            return 0;
        }
    }
    if (changed)
    {
        ui.resetTargets();
        ui.keyFocus = 0;
    }
    if (ui.locked || ui.appBar())
        ui.stopAccent();
    ui.animateStrip();
    if (!ui.layout(previousTab, tabsOnly))
        return 0;
    ui.appendOnly = false;
    ui.stripChanged = false;
    ui.toolsChanged = false;
    // A failed activation may leave the previous native frame on screen.
    // Lift the exclusion only after a complete common frame, never just
    // because the final private tab was removed from Rust's collection.
    if (ui.guarded && canReleaseGuard() && !vh_guard(0))
        return 0;
    return ui.px(ui.barHeight());
}
extern "C" void vh_focus() noexcept
{
    ui.focus();
}
extern "C" int vh_root_focused() noexcept
{
    return GetFocus() == ui.root;
}
extern "C" int vh_menu(int kind, int preference) noexcept
{
    try
    {
        const int choice = showPopup(kind, popup::readingChoice(preference));
        if (choice == ToggleMotion)
        {
            ui.toggleMotion();
            return 0;
        }
        return choice;
    }
    catch (...)
    {
        return -1;
    }
}
extern "C" int vh_read(wchar_t *out, int capacity) noexcept
{
    if (GetWindowTextLength(ui.edit) >= capacity)
        return -1;
    return GetWindowText(ui.edit, out, capacity);
}
extern "C" int vh_state() noexcept
{
    return IsIconic(ui.root) ? 2 : GetForegroundWindow() == ui.root ? 0 : 1;
}
extern "C" int vh_pressure() noexcept
{
    MEMORYSTATUSEX mem{sizeof(mem)};
    return GlobalMemoryStatusEx(&mem) && mem.dwMemoryLoad >= 90;
}
// The PID comes from this WebView2 environment. Read counters only, never
// change process quotas or evict pages from the working set.
extern "C" uint64_t vh_renderer_sample(DWORD pid, uint64_t* cpu) noexcept
{
    HANDLE process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    if (!process) return 0;
    PROCESS_MEMORY_COUNTERS counters{};
    FILETIME created{}, exited{}, kernel{}, user{};
    const bool ok = K32GetProcessMemoryInfo(process, &counters, sizeof(counters))
        && GetProcessTimes(process, &created, &exited, &kernel, &user);
    CloseHandle(process);
    if (!ok) return 0;
    const auto ticks = [](FILETIME t) {
        return (uint64_t(t.dwHighDateTime) << 32) | t.dwLowDateTime;
    };
    *cpu = (ticks(kernel) + ticks(user)) / 10000;
    return counters.WorkingSetSize >> 20;
}
extern "C" void vh_error(const wchar_t *text) noexcept
{
    MessageBox(ui.root, text, L"VectraHorizon", MB_ICONWARNING | MB_OK);
}
#ifdef VH_DEV
#include "capture.hpp"
#endif
