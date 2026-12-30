#pragma once
// Resource 230 supplies the empty modal template. All controls and storage
// belong to this call. List boxes retain native scrolling, selection and keys.
namespace work
{
enum Control
{
    Projects = 301,
    NewProject,
    EditProject,
    Erase,
    Append,
    NameLabel,
    Name,
    Color,
    SearchLabel = 314,
    WindowSource = 316,
    GroupSource,
    KeepSource,
    Links,
    Open,
    Queue,
    Remove,
    Back,
    Save,
    Split,
    Swap,
    Wide,
    Half,
    Sound,
    Search,
    ClearSearch,
    SearchStatus
};
enum class Mode
{
    Browse,
    Create,
    Edit,
    DeleteProject,
    DeleteLink
};
struct Row
{
    const wchar_t *title, *detail;
    int count, state;
};
static_assert(sizeof(Row) == 24 && alignof(Row) == 8 && offsetof(Row, count) == 16 && sizeof(wchar_t) == 2);
constexpr art::C bg = 0xff0b1222, panel = 0xff111d32, stroke = 0xff293b57, mint = 0xff7be9cf,
                 rose = 0xffffabba;
constexpr int width = 802, height = 566;
const wchar_t *status(int state)
{
    return state & 1 ? L"Na janela" : state & 2 ? L"Em espera" : L"Salvo";
}
std::wstring quantity(int n)
{
    return std::to_wstring(n) + (n == 1 ? L" link" : L" links");
}
struct Board
{
    HWND win{}, hover{};
    std::vector<const Row *> sections;
    // Map each visible list row back to its zero-based index in the saved project.
    std::vector<int> visibleLinks;
    unsigned long long visibleMask[2]{};
    int flags{}, *selection{};
    wchar_t *name{};
    HFONT font{};
    float scale{};
    int project = 0, source = 0, chosen = 0;
    Mode mode = Mode::Browse;
    std::wstring error;
    bool replacing{}, typing{}, filtered{};
    ~Board()
    {
        if (font)
            DeleteObject(font);
    }
    HWND child(int id) const
    {
        return GetDlgItem(win, id);
    }
    int px(int n) const
    {
        return int(std::lround(scale * float(n)));
    }
    bool creating() const
    {
        return mode == Mode::Create;
    }
    bool editing() const
    {
        return creating() || mode == Mode::Edit;
    }
    bool confirming() const
    {
        return mode == Mode::DeleteProject || mode == Mode::DeleteLink;
    }
    const Row &active() const
    {
        return *sections[editing() && source < 2 ? source : 2 + project];
    }
    art::C accent() const
    {
        return groupColors[chosen];
    }
    static LRESULT CALLBACK track(HWND item, UINT msg, WPARAM wp, LPARAM lp, UINT_PTR button,
                                  DWORD_PTR data) noexcept
    {
        auto &board = *reinterpret_cast<Board *>(data);
        if (board.mode == Mode::Browse)
        {
            if (msg == WM_GETDLGCODE && lp && wp == VK_ESCAPE && board.filtered)
                return DLGC_WANTMESSAGE;
            if (msg == WM_KEYDOWN && wp == VK_ESCAPE && board.filtered)
            {
                SendMessage(board.win, WM_COMMAND, MAKEWPARAM(ClearSearch, BN_CLICKED), 0);
                return 0;
            }
            if (msg == WM_KEYDOWN && wp == 'F' && GetKeyState(VK_CONTROL) < 0 && GetKeyState(VK_MENU) >= 0)
            {
                SetFocus(board.child(Search));
                SendDlgItemMessage(board.win, Search, EM_SETSEL, 0, -1);
                return 0;
            }
            if (msg == WM_KEYDOWN && wp == VK_DOWN && item == board.child(Search))
            {
                if (!board.visibleLinks.empty())
                    SetFocus(board.child(Links));
                return 0;
            }
            if (msg == WM_CHAR && (wp == ('F' & 31) || wp == VK_ESCAPE))
                return 0;
        }
        if (!button)
            return DefSubclassProc(item, msg, wp, lp);
        if (msg == WM_MOUSEMOVE && board.hover != item)
        {
            TRACKMOUSEEVENT event{sizeof(event), TME_LEAVE, item, 0};
            if (TrackMouseEvent(&event))
            {
                if (board.hover)
                    InvalidateRect(board.hover, nullptr, FALSE);
                board.hover = item;
                InvalidateRect(item, nullptr, FALSE);
            }
        }
        if ((msg == WM_MOUSELEAVE || msg == WM_NCDESTROY) && board.hover == item)
        {
            board.hover = nullptr;
            if (msg == WM_MOUSELEAVE)
                InvalidateRect(item, nullptr, FALSE);
        }
        return DefSubclassProc(item, msg, wp, lp);
    }
    void create(int id, const wchar_t *text, const wchar_t *type = L"BUTTON",
                DWORD style = BS_OWNERDRAW | WS_TABSTOP)
    {
        auto h = CreateWindowEx(0, type, text, WS_CHILD | style, 0, 0, 0, 0, win,
                                reinterpret_cast<HMENU>(INT_PTR(id)), GetModuleHandle(nullptr), nullptr);
        const bool button = style == (BS_OWNERDRAW | WS_TABSTOP);
        if (!h || ((style & WS_TABSTOP) &&
                   !SetWindowSubclass(h, track, button, reinterpret_cast<DWORD_PTR>(this))))
            throw id;
    }
    void init()
    {
        SetWindowText(win, L"Trabalho • VectraHorizon");
        constexpr DWORD list =
            WS_TABSTOP | WS_VSCROLL | LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS;
        create(NewProject, L"+   Novo projeto");
        create(Projects, L"Projetos", L"LISTBOX", list);
        create(EditProject, L"Editar");
        create(Erase, L"Apagar");
        create(Append, L"+  Incluir esta aba");
        create(NameLabel, L"Nome do projeto", L"STATIC", SS_OWNERDRAW);
        create(Name, L"", L"EDIT", ES_AUTOHSCROLL | WS_TABSTOP);
        SendDlgItemMessage(win, Name, EM_SETLIMITTEXT, 32, 0);
        int k = Color;
        for (auto s : {L"Azul", L"Violeta", L"Verde", L"Laranja", L"Rosa", L"Turquesa"})
            create(k++, s);
        create(WindowSource, L"Janela");
        create(GroupSource, L"Grupo");
        create(KeepSource, L"Manter links");
        create(SearchLabel, L"Buscar", L"STATIC", SS_OWNERDRAW);
        create(Search, L"", L"EDIT", ES_AUTOHSCROLL | WS_TABSTOP);
        SendDlgItemMessage(win, Search, EM_SETLIMITTEXT, 256, 0);
        create(SearchStatus, L"Ctrl+F", L"STATIC", SS_OWNERDRAW);
        create(Links, L"Links do projeto", L"LISTBOX", list);
        create(Open, L"Abrir link");
        create(Remove, L"Remover link");
        create(Queue, L"Abrir em espera");
        create(ClearSearch, L"Limpar busca");
        create(Back, L"Cancelar");
        create(Save, L"Salvar");
        create(Split, (flags & 4) ? L"Encerrar divisão" : L"Dividir tela");
        create(Swap, L"Trocar lados");
        create(Wide, L"Ampliar  ⅔");
        create(Half, L"Metades");
        create(Sound, (flags & 16) ? L"Ouvir todas as abas" : L"Ouvir só esta aba");
        create(IDCANCEL, L"Fechar");
        for (size_t i = 2; i < sections.size(); ++i)
            add(Projects, std::wstring(sections[i]->title) + L", " + quantity(sections[i]->count));
        if (sections.size() == 2)
            mode = Mode::Create;
        else
            SendDlgItemMessage(win, Projects, LB_SETCURSEL, 0, 0);
        chosen = active().state;
        fillLinks();
        place();
        refresh();
    }
    void add(int id, const std::wstring &text)
    {
        if (SendDlgItemMessage(win, id, LB_ADDSTRING, 0, reinterpret_cast<LPARAM>(text.c_str())) < 0)
            throw id;
    }
    void fillLinks()
    {
        wchar_t query[257]{};
        filtered = !editing() && GetWindowTextLengthW(child(Search)) > 0;
        if (filtered && !GetDlgItemTextW(win, Search, query, 257))
            throw Search;
        SendDlgItemMessage(win, Links, LB_RESETCONTENT, 0, 0);
        visibleLinks.clear();
        const auto &p = active();
        for (int i = 1; i <= p.count; ++i)
        {
            const auto &l = (&p)[i];
            // Rust supplies only the display host, port and path. Never search hidden URL parameters.
            std::wstring address = std::wstring(l.title) + l.detail;
            if (filtered && FindStringOrdinal(FIND_FROMSTART, address.c_str(), -1, query, -1, TRUE) < 0)
                continue;
            visibleLinks.push_back(i - 1);
            add(Links, address + L", " + status(l.state));
        }
        if (!visibleLinks.empty())
            SendDlgItemMessage(win, Links, LB_SETCURSEL, 0, 0);
        const std::wstring count =
            filtered ? std::to_wstring(visibleLinks.size()) + L" de " + std::to_wstring(p.count) : L"Ctrl+F";
        SetDlgItemTextW(win, SearchStatus, count.c_str());
    }
    void place()
    {
        RECT owner{};
        MONITORINFO info{sizeof(info)};
        if (!GetWindowRect(ui.root, &owner) ||
            !GetMonitorInfo(MonitorFromWindow(ui.root, MONITOR_DEFAULTTONEAREST), &info))
            throw 1;
        auto r = info.rcWork;
        scale = std::min({ui.scale, float(r.right - r.left) / width, float(r.bottom - r.top) / height});
        const int w = px(width), h = px(height);
        const long x = std::clamp((owner.left + owner.right - w) / 2, r.left, r.right - w);
        const long y = std::clamp((owner.top + owner.bottom - h) / 2, r.top, r.bottom - h);
        if (!SetWindowPos(win, nullptr, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE))
            throw 1;
        HRGN mask = CreateRoundRectRgn(0, 0, w + 1, h + 1, px(36), px(36));
        if (mask && !SetWindowRgn(win, mask, TRUE))
            DeleteObject(mask);
        font = CreateFont(-px(16), 0, 0, 0, FW_NORMAL, 0, 0, 0, DEFAULT_CHARSET, 0, 0, CLEARTYPE_QUALITY, 0,
                          L"Segoe UI");
        if (!font)
            throw 1;
        SendDlgItemMessage(win, Name, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
        SendDlgItemMessage(win, Search, WM_SETFONT, reinterpret_cast<WPARAM>(font), TRUE);
        SendDlgItemMessage(win, Projects, LB_SETITEMHEIGHT, 0, px(54));
        SendDlgItemMessage(win, Links, LB_SETITEMHEIGHT, 0, px(46));
    }
    void show(int id, int x, int y, int w, int h, bool visible = true, bool enabled = true)
    {
        HWND item = child(id);
        if (!visible)
        {
            ShowWindow(item, SW_HIDE);
            return;
        }
        EnableWindow(item, enabled);
        if (!SetWindowPos(item, nullptr, px(x), px(y), px(w), px(h),
                          SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW))
            throw id;
    }
    void refresh()
    {
        const auto &p = active();
        const bool edit = editing(), view = mode == Mode::Browse, confirm = confirming();
        int missing = 0;
        bool append = (flags & 1) && p.count < 128;
        for (int index : visibleLinks)
            if (!((&p)[index + 1].state & 3))
                ++missing;
        for (int i = 1; i <= p.count; ++i)
        {
            if ((&p)[i].state & 4)
                append = false;
        }
        show(IDCANCEL, 698, 19, 84, 34);
        show(NewProject, 30, 116, 205, 38, sections.size() > 2,
             view && sections.size() < 26 && sections[0]->count);
        show(Projects, 25, 164, 215, px(54) * 5 > px(270) ? 271 : 270, sections.size() > 2, view);
        show(EditProject, 603, 94, 78, 32, view);
        show(Erase, 689, 94, 78, 32, view);
        show(Append, 609, 140, 158, 36, view, append);
        show(NameLabel, 283, 91, 195, 20, edit);
        show(Name, 296, 122, 202, 23, edit, !replacing);
        for (int k = 0; k < 6; ++k)
        {
            show(Color + k, 527 + 40 * k, 113, 39, 39, edit, !replacing);
            if (edit)
                InvalidateRect(child(Color + k), nullptr, FALSE);
        }
        SetDlgItemText(win, WindowSource, (L"Janela  ·  " + quantity(sections[0]->count)).c_str());
        SetDlgItemText(win, GroupSource,
                       (std::wstring(sections[1]->title) + L"  ·  " + quantity(sections[1]->count)).c_str());
        show(KeepSource, 281, 159, 132, 34, mode == Mode::Edit, !replacing);
        show(WindowSource, creating() ? 281 : 420, 159, creating() ? 228 : 152, 34, edit,
             !replacing && sections[0]->count > 0);
        show(GroupSource, creating() ? 521 : 579, 159, creating() ? 245 : 187, 34, edit,
             !replacing && sections[1]->count > 0);
        show(SearchLabel, 291, 145, 56, 26, view);
        show(Search, 353, 147, 163, 23, view);
        show(SearchStatus, 518, 145, 70, 26, view);
        const bool results = !visibleLinks.empty();
        show(Links, 282, edit ? 205 : 188, 484, 4 * px(46) > px(184) ? 186 : 184, results, !confirm);
        show(Open, 281, 398, filtered ? 99 : 119, 39, view, results);
        show(Remove, filtered ? 388 : 410, 398, filtered ? 111 : 132, 39, view, results && p.count > 1);
        SetDlgItemText(win, Queue,
                       missing ? (L"Abrir em espera  ·  " + std::to_wstring(missing)).c_str()
                               : results ? L"Já estão na janela" : L"Sem resultados");
        show(Queue, filtered ? 507 : 552, 398, filtered ? 157 : 215, 39, view, missing > 0);
        show(ClearSearch, 672, 398, 95, 39, view && filtered);
        show(Back, 444, 398, 128, 39, !view);
        SetDlgItemText(win, Save,
                       confirm      ? (mode == Mode::DeleteProject ? L"Apagar projeto" : L"Remover link")
                       : replacing  ? L"Confirmar troca"
                       : creating() ? L"Criar projeto"
                       : source < 2 ? L"Substituir links…"
                                    : L"Salvar alterações");
        show(Save, 582, 398, 185, 39, !view, p.count > 0);
        const bool quick = view || (sections.size() == 2 && !typing);
        show(Split, 30, 483, 151, 37, true, (flags & 6) != 0 && quick);
        show(Swap, 190, 483, 121, 37, flags & 4, quick);
        show(Wide, 320, 483, 112, 37, flags & 4, quick);
        show(Half, 441, 483, 104, 37, flags & 4, quick);
        show(Sound, 566, 483, 203, 37, true, (flags & 24) != 0 && quick);
        RedrawWindow(win, nullptr, nullptr, RDW_INVALIDATE | RDW_ALLCHILDREN);
    }
    void act(int id, int event)
    {
        if (id == IDCANCEL || id == Back)
        {
            if (replacing)
            {
                replacing = false;
                refresh();
                SetFocus(child(KeepSource));
                return;
            }
            if (mode == Mode::Browse || sections.size() == 2)
            {
                EndDialog(win, 0);
                return;
            }
            // Confirmation only disables the list. Rebuilding it here would
            // select the first result instead of the link the user kept.
            const bool keepLinks = confirming();
            const bool returnToLink = mode == Mode::DeleteLink;
            mode = Mode::Browse;
            chosen = active().state;
            error.clear();
            if (!keepLinks)
                fillLinks();
            refresh();
            SetFocus(child(returnToLink ? Links : Projects));
            return;
        }
        if (id == IDOK)
        {
            id = GetDlgCtrlID(GetFocus());
            if (id == Name)
                id = Save;
            else if (id == Projects)
            {
                SetFocus(child(visibleLinks.empty() ? Search : Links));
                return;
            }
            else if (id == Links || id == Search)
                id = editing() ? Save : Open;
            if (id == IDCANCEL || id == Back)
            {
                act(id, 0);
                return;
            }
            event = 0;
        }
        if (id == Projects && event == LBN_SELCHANGE && mode == Mode::Browse)
        {
            int i = int(SendDlgItemMessage(win, Projects, LB_GETCURSEL, 0, 0));
            if (i < 0 || size_t(i + 2) >= sections.size())
                return;
            project = i;
            chosen = active().state;
            fillLinks();
            refresh();
            return;
        }
        if (id == Links && event == LBN_DBLCLK)
        {
            id = Open;
            event = 0;
        }
        if (id == Search && mode == Mode::Browse)
        {
            if (event == EN_CHANGE)
            {
                fillLinks();
                refresh();
            }
            else if (event == EN_SETFOCUS || event == EN_KILLFOCUS)
                InvalidateRect(win, nullptr, FALSE);
            return;
        }
        if (id == Name && (event == EN_SETFOCUS || event == EN_KILLFOCUS || event == EN_CHANGE))
        {
            if (event == EN_CHANGE)
            {
                error.clear();
                if (font && sections.size() == 2 && typing != (GetWindowTextLength(child(Name)) > 0))
                {
                    typing = !typing;
                    refresh();
                }
            }
            InvalidateRect(win, nullptr, FALSE);
            return;
        }
        auto item = child(id);
        if (event || !item || !IsWindowEnabled(item) || !(GetWindowLong(item, GWL_STYLE) & WS_VISIBLE))
            return;
        if (id == ClearSearch)
        {
            SetFocus(child(Search));
            SetDlgItemTextW(win, Search, L"");
            return;
        }
        if (id >= Color && id < Color + 6)
        {
            chosen = id - Color;
            RedrawWindow(win, nullptr, nullptr, RDW_INVALIDATE | RDW_ALLCHILDREN);
            return;
        }
        if (id == WindowSource || id == GroupSource || id == KeepSource)
        {
            source = id - WindowSource;
            fillLinks();
            refresh();
            return;
        }
        if (id == NewProject || id == EditProject)
        {
            source = id == NewProject ? 0 : 2;
            mode = id == NewProject ? Mode::Create : Mode::Edit;
            chosen = active().state;
            SetDlgItemText(win, Name, creating() ? L"" : active().title);
            fillLinks();
            refresh();
            SetFocus(child(Name));
            SendDlgItemMessage(win, Name, EM_SETSEL, 0, -1);
            return;
        }
        if (id == Erase || id == Remove)
        {
            mode = id == Erase ? Mode::DeleteProject : Mode::DeleteLink;
            refresh();
            SetFocus(child(Back));
            return;
        }
        selection[0] = project;
        const auto row = size_t(SendDlgItemMessage(win, Links, LB_GETCURSEL, 0, 0));
        selection[1] = row < visibleLinks.size() ? visibleLinks[row] : -1;
        selection[2] = chosen;
        int code = 0;
        switch (id)
        {
        case Save:
            if (confirming())
            {
                code = mode == Mode::DeleteProject ? 4 : 8;
                break;
            }
            if (!GetDlgItemText(win, Name, name, 33) ||
                std::wstring_view(name).find_first_not_of(L" \t") == std::wstring_view::npos)
            {
                error = L"Dê um nome ao projeto para salvar.";
            }
            else
            {
                std::wstring s(name);
                s = s.substr(s.find_first_not_of(L" "),
                             s.find_last_not_of(L" ") - s.find_first_not_of(L" ") + 1);
                for (size_t i = 2; i < sections.size(); ++i)
                {
                    if (!creating() && int(i) == project + 2)
                        continue;
                    int result = CompareStringOrdinal(s.c_str(), -1, sections[i]->title, -1, TRUE);
                    if (!result)
                        throw 1;
                    if (result == CSTR_EQUAL)
                        error = L"Esse nome já existe. Escolha outro nome.";
                }
            }
            if (!error.empty())
            {
                SetFocus(child(Name));
                InvalidateRect(win, nullptr, FALSE);
                NotifyWinEvent(EVENT_SYSTEM_ALERT, win, OBJID_CLIENT, CHILDID_SELF);
                return;
            }
            if (!creating() && source < 2 && !replacing)
            {
                replacing = true;
                refresh();
                SetFocus(child(Back));
                return;
            }
            code = creating() ? 1 + source : replacing ? 14 + source : 3;
            break;
        case Queue:
            for (int index : visibleLinks)
                visibleMask[index / 64] |= 1ULL << (index % 64);
            code = 5;
            break;
        case Open:
            code = 6;
            break;
        case Append:
            code = 7;
            break;
        case Split:
            code = 9;
            break;
        case Swap:
            code = 10;
            break;
        case Wide:
            code = 11;
            break;
        case Half:
            code = 12;
            break;
        case Sound:
            code = 13;
            break;
        default:
            return;
        }
        EndDialog(win, code);
    }
    void folder(Canvas &c, float x, float y, art::C ink) const
    {
        c.box(x, y, 13, 9, 3, ink);
        c.box(x, y + 4, 26, 16, 3, art::Horizon::mix(panel, ink, .75f));
        c.box(x + 3, y + 6, 20, 11, 2, art::white);
        c.box(x - 1, y + 9, 28, 12, 3, ink);
    }
    void paint(HDC dc) const
    {
        art::FrameBuffer frame(dc, px(width), px(height), false);
        if (!frame)
            throw 1;
        {
            Canvas c(frame.dc, scale);
            const auto ink = accent();
            c.g.Clear(bg);
            Gdiplus::LinearGradientBrush banner(Gdiplus::PointF(0, 0), Gdiplus::PointF(800, 0),
                                                Gdiplus::Color(0xff1c3357), Gdiplus::Color(bg));
            c.g.FillRectangle(&banner, 0, 0, width, 74);
            c.box(.5f, .5f, width - 1, height - 1, 18, 0x00000000, 0xff394e6c);
            c.box(24, 15, 44, 44, 13, 0xff284776, 0xff486a99);
            c.logo(46, 37, .53f);
            c.label(L"Trabalho", 80, 7, 220, 34, 23, art::white, true, false);
            c.label(L"Projetos e foco", 82, 37, 260, 21, 13, 0xffc5d8f8, false, false);
            c.lock(454, 36, .83f, mint);
            c.label(L"Protegido pelo Windows neste perfil", 467, 19, 222, 34, 12, art::muted, false, false);
            c.box(16, 78, 234, 376, 16, panel, stroke);
            c.box(264, 78, 522, 376, 16, panel, stroke);
            c.label(L"MEUS PROJETOS", 31, 86, 148, 23, 11, art::muted, true, false);
            auto n = std::to_wstring(sections.size() - 2) + L" / 24";
            c.label(n.c_str(), 172, 86, 60, 23, 12, art::muted, false, false, L"Segoe UI", true);
            if (sections.size() == 2)
            {
                // A little stack of pages for the first-run instructions.
                c.box(95, 193, 72, 73, 11, 0xff213859, 0xff355587);
                c.box(107, 183, 72, 70, 11, 0xff25365c, 0xff5a709e);
                c.box(88, 203, 90, 68, 10, 0xff172947, art::blue);
                c.dot(99, 214, 2, rose);
                c.dot(107, 214, 2, mint);
                c.dot(115, 214, 2, art::blue);
                c.line(89, 223, 177, 223, 0xff46628d, 1);
                folder(c, 120, 232, ink);
                c.label(L"Seu primeiro projeto", 25, 291, 215, 28, 16, art::white, true);
                c.label(L"Reúna os links da janela", 23, 323, 219, 21, 13, art::muted);
                c.label(L"ou de um grupo. Retome só", 23, 344, 219, 21, 13, art::muted);
                c.label(L"o que precisar depois.", 23, 365, 219, 21, 13, art::muted);
            }
            const auto &p = active();
            if (editing())
            {
                c.box(282, 113, 229, 39, 9, art::field, GetFocus() == child(Name) ? ink : 0xff4e6380);
                c.label(L"Cor do projeto", 528, 91, 229, 20, 12, art::muted, true, false);
                c.label(replacing    ? L"Trocar os links salvos?"
                        : creating() ? L"NOVO PROJETO"
                                     : L"EDITAR PROJETO",
                        282, 399, 150, 38, 11, replacing ? rose : ink, true, false);
                if (!p.count)
                {
                    c.globe(524, 250, ink);
                    c.label(L"Abra um site para começar", 284, 274, 480, 34, 18, art::white, true);
                    c.label(L"Aguarde a página comum terminar de carregar.", 284, 308, 480, 24, 14,
                            art::muted);
                }
            }
            else
            {
                c.label(p.title, 280, 83, 310, 31, 20, ink, true, false);
                int present = 0;
                for (int i = 1; i <= p.count; ++i)
                    if ((&p)[i].state & 3)
                        ++present;
                std::wstring summary =
                    quantity(p.count) + L"   /   " + std::to_wstring(present) + L" na janela";
                c.label(summary.c_str(), 282, 112, 199, 22, 13, art::muted, false, false);
                c.box(490, 121, 94, 4, 2, stroke);
                c.box(490, 121, 94.f * float(present) / float(p.count), 4, 2, ink);
                if (confirming())
                {
                    c.label(mode == Mode::DeleteProject ? L"Todos os links deste projeto serão removidos."
                                                        : L"Somente o link selecionado será removido.",
                            282, 139, 484, 36, 14, rose, false, false);
                    c.label(mode == Mode::DeleteProject ? L"Apagar projeto?" : L"Remover link?", 280, 391,
                            156, 28, 15, rose, true, false);
                    c.label(L"As abas ficam abertas.", 280, 416, 159, 20, 12, art::muted, false, false);
                }
                else
                {
                    const bool focus = GetFocus() == child(Search);
                    c.box(282, 140, 315, 36, 9, art::field, focus ? ink : 0xff4e6380);
                    if (visibleLinks.empty())
                    {
                        c.globe(524, 242, ink);
                        c.label(L"Nenhum link encontrado", 284, 267, 480, 32, 17, art::white, true);
                        c.label(L"Busque pelo domínio ou pelo caminho do link.", 284, 300, 480, 24,
                                14, art::muted);
                    }
                }
            }
            c.label(L"TELA E SOM", 31, 458, 185, 21, 11, art::muted, true, false);
            if (!(flags & 4))
                c.label((flags & 2) ? L"Trabalhe com dois sites lado a lado."
                                    : L"Abra dois sites comuns para dividir a tela.",
                        193, 483, 366, 37, 13, art::muted, false, false);
            c.label(!error.empty() ? error.c_str()
                    : filtered && !confirming()
                        ? L"Abrir em espera inclui só os resultados que ainda não estão na janela."
                    : GetFocus() == child(Search)
                        ? L"Busque pelo domínio ou caminho. Enter abre o link selecionado."
                        : L"Somente links comuns, com parâmetros. Abas privadas e VPN ficam de fora.",
                    28, 529, 590, 25, 12, error.empty() ? art::muted : rose, false, false);
            c.label(filtered && !confirming() ? L"Esc para limpar a busca" : L"Tab   •   Setas   •   Esc",
                    600, 529, 172, 25, 12, art::muted, false, false,
                    L"Segoe UI", true);
        }
        BitBlt(dc, 0, 0, px(width), px(height), frame.dc, 0, 0, SRCCOPY);
    }
    void draw(const DRAWITEMSTRUCT &d) const
    {
        const int id = int(d.CtlID);
        const float x = float(d.rcItem.left) / scale, y = float(d.rcItem.top) / scale,
                    w = float(d.rcItem.right - d.rcItem.left) / scale,
                    h = float(d.rcItem.bottom - d.rcItem.top) / scale;
        Canvas c(d.hDC, scale);
        const bool focus = d.itemState & ODS_FOCUS, down = d.itemState & ODS_SELECTED;
        auto ink = accent();
        if (id == Projects || id == Links)
        {
            if (d.itemID == UINT(-1))
                return;
            const bool proj = id == Projects;
            const auto &p = active();
            if ((proj && d.itemID + 2 >= sections.size()) || (!proj && d.itemID >= visibleLinks.size()))
                return;
            const int link = proj ? 0 : visibleLinks[d.itemID] + 1;
            if (link > p.count)
                return;
            const auto &row = proj ? *sections[d.itemID + 2] : (&p)[link];
            if (proj)
                ink = groupColors[row.state];
            const auto fill = down ? art::Horizon::mix(panel, ink, .17f) : proj ? panel : 0xff17263e;
            c.box(x, y, w, h, 0, panel);
            c.box(x + 1, y + 2, w - 2, h - 4, 9, fill, focus ? art::white : down ? ink : 0);
            if (proj)
            {
                folder(c, x + 12, y + 16, ink);
                c.label(row.title, x + 47, y + 5, w - 57, 23, 14, art::white, true, false);
                c.label(quantity(row.count).c_str(), x + 47, y + 27, w - 57, 19, 12, art::muted, false,
                        false);
            }
            else
            {
                c.label(std::to_wstring(link).c_str(), x + 4, y, 32, h, 12, ink, true);
                c.label(row.title, x + 39, y + 2, w - 164, 23, 14, art::white, true, false);
                c.label(row.detail, x + 39, y + 22, w - 164, 20, 12, art::muted, false, false);
                auto tone = (row.state & 1) ? mint : (row.state & 2) ? 0xffffc37d : art::muted;
                c.dot(x + w - 96, y + 23, 3, tone);
                c.label(status(row.state), x + w - 87, y, 83, h, 12, tone, false, false);
            }
            return;
        }
        const auto base = (id == IDCANCEL || (id >= Split && id <= Sound)) ? bg : panel;
        c.g.Clear(base);
        wchar_t text[96]{};
        GetWindowText(d.hwndItem, text, 96);
        if (id == SearchLabel || id == SearchStatus)
        {
            c.g.Clear(art::field);
            if (id == SearchLabel)
                c.label(text, 0, 0, w, h, 13, ink, true);
            else
                c.label(text, 0, 0, w, h, 12, filtered ? ink : art::muted, true, false, L"Segoe UI", true);
            return;
        }
        if (id == NameLabel)
        {
            c.label(text, 0, 0, w, h, 12, art::muted, true, false);
            return;
        }
        const bool disabled = d.itemState & ODS_DISABLED;
        if (id >= Color && id < Color + 6)
        {
            auto color = groupColors[id - Color];
            if (focus)
                c.box(1, 1, w - 2, h - 2, 9, base, art::white);
            if (id == chosen + Color)
            {
                c.dot(w / 2, h / 2, 16, color);
                c.dot(w / 2, h / 2, 14, base);
            }
            c.dot(w / 2, h / 2, 11, color);
            if (id == chosen + Color)
            {
                c.line(w / 2 - 5, h / 2, w / 2 - 1, h / 2 + 4, bg, 2);
                c.line(w / 2 - 1, h / 2 + 4, w / 2 + 6, h / 2 - 4, bg, 2);
            }
            return;
        }
        if (id == Save && (confirming() || replacing))
            ink = rose;
        const bool primary = !disabled && (id == Save || id == Queue || id == NewProject ||
                                           (id == Open && filtered));
        const bool checked = id == WindowSource + source;
        auto fill = disabled  ? 0xff19273c
                    : primary ? ink
                    : checked ? art::Horizon::mix(panel, ink, .2f)
                              : 0xff203451;
        if (hover == d.hwndItem && !disabled)
            fill = art::Horizon::mix(fill, art::white, .15f);
        if (down)
            fill = art::Horizon::mix(fill, bg, .20f);
        c.box(1, y + 1, w - 2, h - 2, 9, fill, focus ? art::white : checked ? ink : 0);
        if (focus && primary)
            c.box(3, y + 3, w - 6, h - 6, 7, fill, bg);
        auto fg = disabled ? 0xff8fa4bd : primary ? bg : id == Erase ? rose : checked ? ink : art::white;
        if (id == Sound)
            c.speaker(22, h / 2, false, (flags & 16) != 0, fg);
        if (id == Split)
        {
            c.box(10, h / 2 - 6, 18, 12, 2, fill, fg);
            c.line(19, h / 2 - 5, 19, h / 2 + 5, fg, 1);
        }
        float pad = (id == Sound || id == Split) ? 28.f : 0.f;
        c.label(text, pad, 0, w - pad, h, 13, fg, primary || checked);
    }
};

INT_PTR CALLBACK dialog(HWND win, UINT msg, WPARAM wp, LPARAM lp) noexcept
{
    auto b = reinterpret_cast<Board *>(GetWindowLongPtr(win, DWLP_USER));
    try
    {
        if (msg == WM_INITDIALOG)
        {
            b = reinterpret_cast<Board *>(lp);
            SetWindowLongPtr(win, DWLP_USER, lp);
            b->win = win;
            b->init();
            SetFocus(b->child(b->creating() ? Name : Projects));
            return FALSE;
        }
        if (!b)
            return FALSE;
        switch (msg)
        {
        case WM_COMMAND:
            b->act(LOWORD(wp), HIWORD(wp));
            return TRUE;
        case WM_CLOSE:
            return EndDialog(win, 0);
        case WM_ERASEBKGND:
            return TRUE;
        case WM_PAINT: {
            art::PaintSession paint(win);
            if (paint.dc)
                b->paint(paint.dc);
            return TRUE;
        }
        case WM_PRINTCLIENT:
            b->paint(reinterpret_cast<HDC>(wp));
            return TRUE;
        case WM_DRAWITEM:
            b->draw(*reinterpret_cast<DRAWITEMSTRUCT *>(lp));
            return TRUE;
        case WM_CTLCOLORLISTBOX:
            SetDCBrushColor(reinterpret_cast<HDC>(wp), RGB(17, 29, 50));
            return reinterpret_cast<INT_PTR>(GetStockObject(DC_BRUSH));
        case WM_CTLCOLOREDIT:
            SetTextColor(reinterpret_cast<HDC>(wp), RGB(245, 247, 255));
            SetBkColor(reinterpret_cast<HDC>(wp), art::fieldBrush);
            return reinterpret_cast<INT_PTR>(ui.brush);
        }
    }
    catch (...)
    {
        EndDialog(win, -1);
        return TRUE;
    }
    return FALSE;
}
} // namespace work
extern "C" int vh_work(const work::Row *rows, size_t len, int flags, int *selection, wchar_t *name,
                       unsigned long long *visibleMask) noexcept
{
    if (!rows || len < 2 || len > 26 * 129 || !selection || !name || !visibleMask || !ui.root ||
        ui.locked || ui.privacy())
        return -1;
    try
    {
        work::Board board;
        board.flags = flags;
        board.selection = selection;
        board.name = name;
        for (size_t i = 0; i < len;)
        {
            const auto &r = rows[i];
            if (!r.title || r.count < 0 || r.count > 128 || size_t(r.count) >= len - i || r.state < 0 ||
                r.state >= 6 || (board.sections.size() >= 2 && !r.count) || board.sections.size() >= 26)
                return -1;
            board.sections.push_back(&r);
            for (int k = 1; k <= r.count; ++k)
                if (!rows[i + k].title || !rows[i + k].detail)
                    return -1;
            i += size_t(r.count) + 1;
        }
        if (board.sections.size() < 2)
            return -1;
        const int result = int(DialogBoxParam(GetModuleHandle(nullptr), MAKEINTRESOURCE(230), ui.root,
                                              work::dialog, reinterpret_cast<LPARAM>(&board)));
        if (result == 5)
        {
            visibleMask[0] = board.visibleMask[0];
            visibleMask[1] = board.visibleMask[1];
        }
        return result;
    }
    catch (...)
    {
        return -1;
    }
}
