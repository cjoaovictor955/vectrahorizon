#pragma once

// Included by shell.cpp after the style store and the shell's drawing helpers.
namespace custom
{
namespace editor
{
constexpr int wide = 484, tall = 514;
constexpr auto className = L"VectraHorizon.Customize";
enum Id
{
    Colors = 10,
    Tabs,
    Interface,
    Home,
    Theme = 20,
    Accent = 30,
    Width = 40,
    Radius,
    Lines = 50,
    CloseMode = 60,
    Scale = 70,
    Motion,
    Icons,
    Backdrop = 80,
    Image = 90,
    Dim,
    Clock,
    Reset = 100,
    CancelEdit,
    Apply,
    Dismiss
};

struct Control
{
    int id, page;
    const wchar_t *label;
    int x, y, w, h;
    int Style::*field{};
    int first{}, step{}, last{};
    bool slider() const
    {
        return step > 0;
    }
    bool selected() const
    {
        if (!field || slider())
            return false;
        return current.*field == (id == Icons || id == Clock ? 1 : id - first);
    }
};
constexpr auto controls = std::to_array<Control>(
    {{Colors, 0, L"Cores", 20, 62, 108, 40},
     {Tabs, 0, L"Abas", 132, 62, 108, 40},
     {Interface, 0, L"Interface", 244, 62, 108, 40},
     {Home, 0, L"Início", 356, 62, 108, 40},

     {Theme, Colors, L"Noite", 20, 144, 144, 52, &Style::theme, Theme},
     {Theme + 1, Colors, L"Grafite", 170, 144, 144, 52, &Style::theme, Theme},
     {Theme + 2, Colors, L"Oceano", 320, 144, 144, 52, &Style::theme, Theme},
     {Theme + 3, Colors, L"Ametista", 20, 200, 144, 52, &Style::theme, Theme},
     {Theme + 4, Colors, L"Floresta", 170, 200, 144, 52, &Style::theme, Theme},
     {Theme + 5, Colors, L"Vinho", 320, 200, 144, 52, &Style::theme, Theme},
     {Accent, Colors, L"Azul", 20, 292, 144, 52, &Style::accent, Accent},
     {Accent + 1, Colors, L"Turquesa", 170, 292, 144, 52, &Style::accent, Accent},
     {Accent + 2, Colors, L"Lilás", 320, 292, 144, 52, &Style::accent, Accent},
     {Accent + 3, Colors, L"Âmbar", 20, 348, 144, 52, &Style::accent, Accent},
     {Accent + 4, Colors, L"Rosa", 170, 348, 144, 52, &Style::accent, Accent},
     {Accent + 5, Colors, L"Verde", 320, 348, 144, 52, &Style::accent, Accent},

     {Width, Tabs, L"Largura das abas", 20, 141, 444, 34, &Style::width, 110, 10, 240},
     {Radius, Tabs, L"Raio dos cantos", 20, 207, 444, 34, &Style::radius, 0, 2, 14},
     {Lines, Tabs, L"Sem linha", 20, 275, 108, 46, &Style::lines, Lines},
     {Lines + 1, Tabs, L"Fina", 132, 275, 108, 46, &Style::lines, Lines},
     {Lines + 2, Tabs, L"Dupla", 244, 275, 108, 46, &Style::lines, Lines},
     {Lines + 3, Tabs, L"Grossa", 356, 275, 108, 46, &Style::lines, Lines},
     {CloseMode, Tabs, L"Ao passar o cursor", 20, 361, 170, 40, &Style::close, CloseMode},
     {CloseMode + 1, Tabs, L"Sempre", 194, 361, 112, 40, &Style::close, CloseMode},
     {CloseMode + 2, Tabs, L"Só na aba ativa", 310, 361, 154, 40, &Style::close, CloseMode},

     {Scale, Interface, L"Tamanho da interface", 20, 149, 444, 34, &Style::scale, 85, 5, 130},
     {Motion, Interface, L"Duração das animações", 20, 249, 444, 34, &Style::motion, 0, 25, 200},
     {Icons, Interface, L"Mostrar ícones dos sites nas abas", 20, 340, 444, 54, &Style::icons},

     {Backdrop, Home, L"Horizonte", 20, 146, 108, 44, &Style::backdrop, Backdrop},
     {Backdrop + 1, Home, L"Cor sólida", 132, 146, 108, 44, &Style::backdrop, Backdrop},
     {Backdrop + 2, Home, L"Degradê", 244, 146, 108, 44, &Style::backdrop, Backdrop},
     {Backdrop + 3, Home, L"Imagem", 356, 146, 108, 44, &Style::backdrop, Backdrop},
     {Image, Home, L"Escolher imagem…", 20, 205, 166, 40},
     {Dim, Home, L"Escurecer imagem", 20, 286, 444, 34, &Style::dim, 0, 5, 90},
     {Clock, Home, L"Exibir relógio na página inicial", 20, 340, 444, 54, &Style::clock},

     {Reset, 0, L"Restaurar padrão", 20, 454, 158, 40},
     {CancelEdit, 0, L"Cancelar", 226, 454, 112, 40},
     {Apply, 0, L"Aplicar", 342, 454, 122, 40},
     {Dismiss, 0, L"Fechar sem aplicar", 428, 12, 36, 36}});

const Control *findControl(int id)
{
    for (const auto &c : controls)
        if (c.id == id)
            return &c;
    return nullptr;
}

// One modeless tool per shell. Preview edits the live style, never the saved baseline.
struct Editor
{
    HWND win{}, hover{};
    Style original;
    int page{Colors};
    float dpi{1};
    const wchar_t *error{};
    bool busy{};

    int px(int n) const
    {
        return int(std::lround(float(n) * dpi));
    }
    HWND child(int id) const
    {
        return GetDlgItem(win, id);
    }
    art::C background() const
    {
        return base(current.theme);
    }
    art::C ink() const
    {
        return highlight(current.accent);
    }
    void refresh()
    {
        for (const auto &c : controls)
        {
            const auto item = child(c.id);
            const bool visible = !c.page || c.page == page;
            if (visible)
            {
                std::wstring name = c.label;
                if (c.slider())
                {
                    const int n = current.*c.field;
                    const int position = (n - c.first) / c.step;
                    if (SendMessage(item, TBM_GETPOS, 0, 0) != position)
                        SendMessage(item, TBM_SETPOS, TRUE, position);
                    name += L", " + std::to_wstring(n) + (c.id == Width || c.id == Radius ? L" px" : L"%");
                }
                else if (c.id == Icons || c.id == Clock)
                    name += c.selected() ? L", ativado" : L", desativado";
                else if (c.id == page || c.selected())
                    name += L", selecionado";
                if (c.id == Dim)
                    EnableWindow(item, current.backdrop == 3);
                std::array<wchar_t, 128> old{};
                GetWindowText(item, old.data(), int(old.size()));
                if (name != old.data())
                    SetWindowText(item, name.c_str());
            }
            if (bool(GetWindowLongPtr(item, GWL_STYLE) & WS_VISIBLE) != visible)
                ShowWindow(item, visible ? SW_SHOWNOACTIVATE : SW_HIDE);
        }
        RedrawWindow(win, nullptr, nullptr, RDW_INVALIDATE | RDW_ALLCHILDREN);
    }

    void act(int id)
    {
        const auto c = findControl(id);
        if (!c || busy || !win || (c->page && c->page != page))
            return;
        if (id >= Colors && id <= Home)
        {
            page = id;
            SetFocus(child(id));
            refresh();
            return;
        }
        busy = true;
        struct UnlockEditor
        {
            bool &flag;
            ~UnlockEditor()
            {
                flag = false;
            }
        } unlock{busy};
        error = nullptr;
        if (id == Apply || id == CancelEdit || id == Dismiss)
        {
            if (id == Apply ? save() : preview(original))
            {
                if (win)
                    DestroyWindow(win);
                return;
            }
            error = id == Apply ? L"Não foi possível salvar. Tente aplicar novamente."
                                : L"Não foi possível recuperar a aparência anterior.";
        }
        else
        {
            Style next = id == Reset ? Style{} : current;
            if (id == Image || (id == Backdrop + 3 && next.image.empty()))
            {
                if (!pick(next) || !win)
                    return;
                next.backdrop = 3;
            }
            else if (c->slider())
            {
                const int value = c->first + c->step * int(SendMessage(child(id), TBM_GETPOS, 0, 0));
                if (value == next.*c->field)
                    return;
                next.*c->field = value;
            }
            else if (id == Icons || id == Clock)
                next.*c->field = !c->selected();
            else if (c->field)
                next.*c->field = id - c->first;
            if (!preview(next))
                error = L"Prévia indisponível. Confira a imagem ou escolha outra opção.";
        }
        if (win)
            refresh();
    }

    void place(const RECT &anchor, UINT resolution, bool initial)
    {
        MONITORINFO info{sizeof(info)};
        RECT work = anchor;
        if (GetMonitorInfo(MonitorFromRect(&anchor, MONITOR_DEFAULTTONEAREST), &info))
            work = info.rcWork;
        dpi = std::min({float(resolution ? resolution : 96) / 96.f, float(work.right - work.left) / wide,
                        float(work.bottom - work.top) / tall});
        const int w = px(wide), h = px(tall);
        const int x = initial ? anchor.right - w - px(22) : anchor.left;
        const int y = initial ? anchor.top + px(100) : anchor.top;
        SetWindowPos(win, nullptr, std::clamp<int>(x, work.left, work.right - w),
                     std::clamp<int>(y, work.top, work.bottom - h), w, h, SWP_NOACTIVATE | SWP_NOZORDER);
        const auto region = CreateRoundRectRgn(0, 0, w + 1, h + 1, px(30), px(30));
        if (region && !SetWindowRgn(win, region, TRUE))
            DeleteObject(region);
        for (const auto &c : controls)
            SetWindowPos(child(c.id), nullptr, px(c.x), px(c.y), px(c.w), px(c.h),
                         SWP_NOACTIVATE | SWP_NOZORDER);
    }

    void paint(HDC dc) const
    {
        if (!dc)
            return;
        Canvas canvas(dc, dpi);
        const auto bg = background(), accent = ink();
        canvas.g.Clear(bg);
        canvas.box(.5f, .5f, wide - 1, tall - 1, 15, bg, art::Horizon::mix(bg, accent, .45f));
        canvas.logo(35, 30, .48f);
        canvas.label(L"Personalizar", 58, 10, 200, 40, 20, art::white, true, false);
        canvas.dot(296, 30, 4, accent);
        canvas.label(L"Prévia ao vivo", 305, 10, 118, 40, 13, accent, true, false);
        const auto title = [&](const wchar_t *label, float y) {
            canvas.label(label, 21, y, 438, 24, 14, art::white, true, false);
        };
        const auto help = [&](const wchar_t *label, float y) {
            canvas.label(label, 21, y, 438, 24, 13, art::muted, false, false);
        };
        for (const auto &c : controls)
        {
            if (c.page != page || !c.slider())
                continue;
            const float y = float(c.y) - 25;
            title(c.label, y);
            const int value = current.*c.field;
            const std::wstring text =
                c.id == Motion && !value
                    ? L"Desativadas"
                    : std::to_wstring(value) + (c.id == Width || c.id == Radius ? L" px" : L"%");
            canvas.label(text.c_str(), 330, y, 132, 24, 14,
                         c.id == Dim && current.backdrop != 3 ? art::muted : accent, true, false, L"Segoe UI",
                         true);
        }
        if (page == Colors)
        {
            title(L"Tema", 116);
            title(L"Cor de destaque", 264);
        }
        else if (page == Tabs)
        {
            title(L"Indicador da aba ativa", 247);
            title(L"Botão de fechar aba", 333);
        }
        else if (page == Interface)
        {
            help(L"Ajusta o navegador sem mudar o zoom dos sites.", 183);
            help(L"Use 0% para desativar ou 200% para dobrar a duração.", 283);
        }
        else if (page == Home)
        {
            title(L"Fundo da página inicial", 117);
            const auto file = current.image.substr(current.image.find_last_of(L"/\\") + 1);
            canvas.label(file.empty() ? L"Nenhuma imagem escolhida" : file.c_str(), 196, 205, 267, 40, 13,
                         art::muted, false, false);
        }
        const auto hint = page == Home ? L"Arraste os atalhos na nova aba para trocar a ordem."
                                       : L"Arraste pelo título para mover a janela.";
        canvas.label(error ? error : hint, 21, 409, 442, 28, 13, error ? 0xffffb4ac : art::muted, false,
                     false);
        canvas.line(22, 442, 462, 442, art::Horizon::mix(bg, art::white, .14f), 1);
    }

    void button(const DRAWITEMSTRUCT &draw) const
    {
        const auto c = findControl(int(draw.CtlID));
        if (!c)
            return;
        Canvas a(draw.hDC, dpi);
        const float w = float(c->w), h = float(c->h), mid = h / 2;
        const auto bg = background(), accent = ink();
        const int id = c->id;
        const bool checked = c->selected() || id == page;
        const bool hot = hover == draw.hwndItem, focus = GetFocus() == draw.hwndItem;
        const bool down = (draw.itemState & ODS_SELECTED) != 0;
        const auto mix = art::Horizon::mix;
        a.g.Clear(bg);
        const auto fill = id == Apply ? mix(accent, art::white, hot ? .2f : 0.f)
                                      : mix(bg, checked ? accent : art::white,
                                            checked         ? .18f
                                            : hot           ? .14f
                                            : id == Dismiss ? 0.f
                                                            : .067f);
        // Keep the focus ring separate from the selection border and the bright Apply fill.
        if (focus)
        {
            a.box(0, 0, w, h, 11, art::white);
            a.box(2, 2, w - 4, h - 4, 9, bg);
        }
        const float inset = focus ? 4.f : 1.f;
        a.box(inset, inset, w - 2 * inset, h - 2 * inset, 11 - inset,
              down ? mix(fill, accent, .3f) : fill, checked ? accent : 0);
        if (id == Dismiss)
        {
            a.line(13, 13, 23, 23, art::white);
            a.line(13, 23, 23, 13, art::white);
        }
        else if (c->first == Theme || c->first == Accent)
        {
            const auto color = c->first == Theme ? base(id - Theme) : highlight(id - Accent);
            a.dot(24, mid, 13, mix(color, art::white, .38f));
            a.dot(24, mid, 12, color);
            a.label(c->label, 43, 0, w - 64, h, 13, art::white, checked, false);
            if (checked)
            {
                a.line(w - 21, mid, w - 17, mid + 4, accent, 2);
                a.line(w - 17, mid + 4, w - 10, mid - 5, accent, 2);
            }
        }
        else if (id == Icons || id == Clock)
        {
            a.label(c->label, 15, 0, w - 90, h, 14, art::white, true, false);
            a.box(w - 60, mid - 11, 44, 22, 11, checked ? accent : art::muted);
            a.dot(w - (checked ? 27.f : 49.f), mid, 8, bg);
        }
        else
        {
            const bool indicator = c->first == Lines;
            a.label(c->label, 0, 0, w, h - (indicator ? 9 : 0), 14,
                    id == Apply ? bg
                    : checked   ? accent
                                : art::white,
                    checked || id == Apply);
            if (indicator && id > Lines)
            {
                a.line(33, 34, 75, 34, accent, id == Lines + 3 ? 4.f : 1.5f);
                if (id == Lines + 2)
                    a.line(33, 38, 75, 38, accent, 1.5f);
            }
            if (checked && !indicator)
                a.box(w / 2 - 11, h - inset - 4, 22, 3, 1.5f, accent);
        }
    }

    void track(const NMCUSTOMDRAW &draw) const
    {
        const HWND item = draw.hdr.hwndFrom;
        RECT thumb{}, area{};
        SendMessage(item, TBM_GETTHUMBRECT, 0, reinterpret_cast<LPARAM>(&thumb));
        GetClientRect(item, &area);
        const float x = float(thumb.left + thumb.right) / (2 * dpi), y = float(area.bottom) / (2 * dpi);
        const float w = float(area.right) / dpi;
        const auto bg = background(), accent = IsWindowEnabled(item) ? ink() : art::muted;
        Canvas a(draw.hdc, dpi);
        a.g.Clear(bg);
        if (item == GetFocus())
        {
            a.box(0, 0, w, 2 * y, 9, art::white);
            a.box(2, 2, w - 4, 2 * y - 4, 7, bg);
        }
        a.line(11, y, w - 11, y, art::Horizon::mix(bg, art::white, .38f), 5);
        a.line(11, y, x, y, accent, 5);
        const float radius = item == hover ? 10.f : 9.f;
        a.dot(x, y, radius + 1, bg);
        a.dot(x, y, radius, accent);
        a.dot(x, y, 4, bg);
    }
};
Editor dialog;

LRESULT CALLBACK input(HWND item, UINT message, WPARAM wp, LPARAM lp, UINT_PTR, DWORD_PTR) noexcept
{
    if (message == WM_MOUSEMOVE && dialog.hover != item)
    {
        TRACKMOUSEEVENT track{sizeof(track), TME_LEAVE, item, 0};
        if (TrackMouseEvent(&track))
        {
            if (dialog.hover)
                InvalidateRect(dialog.hover, nullptr, FALSE);
            dialog.hover = item;
            InvalidateRect(item, nullptr, FALSE);
        }
    }
    if (message == WM_MOUSELEAVE && dialog.hover == item)
    {
        dialog.hover = nullptr;
        InvalidateRect(item, nullptr, FALSE);
    }
    if (message == WM_KEYDOWN)
    {
        const int id = GetDlgCtrlID(item);
        const bool ctrl = (GetKeyState(VK_CONTROL) & 0x8000) != 0;
        const bool shift = (GetKeyState(VK_SHIFT) & 0x8000) != 0;
        int target{};
        if (wp == VK_ESCAPE)
            target = CancelEdit;
        else if (wp == VK_TAB && ctrl)
            target = Colors + (dialog.page - Colors + (shift ? 3 : 1)) % 4;
        else if (wp == VK_TAB)
        {
            if (auto next = GetNextDlgTabItem(dialog.win, item, shift))
                SetFocus(next);
            return 0;
        }
        else if (wp == VK_RETURN)
            target = ctrl ? Apply : id;
        else if (id >= Colors && id <= Home && (wp == VK_LEFT || wp == VK_RIGHT))
            target = Colors + (id - Colors + (wp == VK_LEFT ? 3 : 1)) % 4;
        if (target)
        {
            SendMessage(dialog.win, WM_COMMAND, MAKEWPARAM(target, BN_CLICKED), 0);
            return 0;
        }
    }
    if (message == WM_CHAR && (wp == VK_TAB || wp == VK_RETURN || wp == VK_ESCAPE))
        return 0;
    return DefSubclassProc(item, message, wp, lp);
}

LRESULT CALLBACK procedure(HWND win, UINT msg, WPARAM wp, LPARAM lp) noexcept
{
    try
    {
        switch (msg)
        {
        case WM_CREATE:
            dialog.win = win;
            for (const auto &c : controls)
            {
                const DWORD style = WS_CHILD | WS_TABSTOP | (c.slider() ? TBS_NOTICKS : BS_OWNERDRAW);
                const auto item = CreateWindowEx(0, c.slider() ? TRACKBAR_CLASS : L"BUTTON", c.label, style,
                                                 0, 0, 0, 0, win, reinterpret_cast<HMENU>(INT_PTR(c.id)),
                                                 GetModuleHandle(nullptr), nullptr);
                if (!item || !SetWindowSubclass(item, input, 1, 0))
                    return -1;
                if (c.slider())
                {
                    SendMessage(item, TBM_SETRANGE, FALSE, MAKELPARAM(0, (c.last - c.first) / c.step));
                    SendMessage(item, TBM_SETPAGESIZE, 0, 1);
                }
            }
            return 0;
        case WM_NCHITTEST: {
            POINT p{GET_X_LPARAM(lp), GET_Y_LPARAM(lp)};
            if (ScreenToClient(win, &p) && p.y < dialog.px(57) && p.x < dialog.px(425))
                return HTCAPTION;
            return HTCLIENT;
        }
        case WM_DPICHANGED:
            dialog.place(*reinterpret_cast<RECT *>(lp), HIWORD(wp), false);
            return 0;
        case WM_ERASEBKGND:
            return 1;
        case WM_PAINT: {
            art::PaintSession draw(win);
            dialog.paint(draw.dc);
            return 0;
        }
        case WM_PRINTCLIENT:
            dialog.paint(reinterpret_cast<HDC>(wp));
            return 0;
        case WM_DRAWITEM:
            dialog.button(*reinterpret_cast<DRAWITEMSTRUCT *>(lp));
            return TRUE;
        case WM_NOTIFY:
            if (reinterpret_cast<NMHDR *>(lp)->code == NM_CUSTOMDRAW)
            {
                const auto &draw = *reinterpret_cast<NMCUSTOMDRAW *>(lp);
                if (draw.dwDrawStage == CDDS_PREPAINT)
                {
                    dialog.track(draw);
                    return CDRF_SKIPDEFAULT;
                }
            }
            break;
        case WM_HSCROLL:
            if (lp)
                dialog.act(GetDlgCtrlID(reinterpret_cast<HWND>(lp)));
            return 0;
        case WM_COMMAND:
            if (HIWORD(wp) == BN_CLICKED)
                dialog.act(LOWORD(wp));
            return 0;
        case WM_CLOSE:
            dialog.act(CancelEdit);
            return 0;
        case WM_SETFOCUS:
            SetFocus(dialog.child(dialog.page));
            return 0;
        case WM_NCDESTROY:
            dialog.win = nullptr;
            dialog.hover = nullptr;
            break;
        }
    }
    catch (...)
    {
        if (msg == WM_CREATE)
            return -1;
        dialog.error = L"Falha ao atualizar a prévia. Tente novamente.";
        if (msg != WM_PAINT && msg != WM_DRAWITEM)
            InvalidateRect(win, nullptr, FALSE);
        return 0;
    }
    return DefWindowProc(win, msg, wp, lp);
}
} // namespace editor

void shutdown() noexcept
{
    if (editor::dialog.win)
        DestroyWindow(editor::dialog.win);
}

bool open(HWND owner) noexcept
{
    using namespace editor;
    if (dialog.win)
    {
        SetForegroundWindow(dialog.win);
        return true;
    }
    try
    {
        RECT anchor{};
        if (!GetWindowRect(owner, &anchor))
            return false;
        INITCOMMONCONTROLSEX init{sizeof(init), ICC_BAR_CLASSES};
        if (!InitCommonControlsEx(&init))
            return false;
        WNDCLASS cls{};
        cls.lpfnWndProc = procedure;
        cls.hInstance = GetModuleHandle(nullptr);
        cls.hCursor = LoadCursor(nullptr, IDC_ARROW);
        cls.lpszClassName = className;
        if (!RegisterClass(&cls) && GetLastError() != ERROR_CLASS_ALREADY_EXISTS)
            return false;
        dialog = Editor{};
        dialog.original = current;
        const auto window = CreateWindowEx(WS_EX_TOOLWINDOW, className, L"Personalizar • VectraHorizon",
                                           WS_POPUP | WS_CLIPCHILDREN, anchor.left, anchor.top, 1, 1, owner,
                                           nullptr, cls.hInstance, nullptr);
        if (!window)
            return false;
        dialog.place(anchor, GetDpiForWindow(owner), true);
        dialog.refresh();
        ShowWindow(window, SW_SHOW);
        SetFocus(dialog.child(Colors));
        return true;
    }
    catch (...)
    {
        shutdown();
        return false;
    }
}
} // namespace custom
