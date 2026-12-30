#pragma once
// A native popup keeps Windows' dismissal, keyboard navigation, scrolling
// and focus behavior. Its model and brush live only while the menu is open.
namespace popup
{
constexpr art::C surface = 0xff0f182b, subtle = 0xffb6c8e5, mint = 0xff8de8d3;
constexpr art::C ice = 0xffb6d8ff, lilac = 0xffcdbaff, rule = 0xff30415d;
constexpr float widthFor(int kind)
{
    if (kind == ListTabs)
        return 402.f;
    return kind >= TabMenu && kind < GroupMenu ? 320.f : 376.f;
}
constexpr int canDuplicate = 1 << 18;
constexpr int canSave = 1 << 22, canPair = 1 << 23;
// Results returned directly to Browser::tab_action, outside the indexed menus.
constexpr int groupFirst = 5400, groupLast = 5401;

int tabNumber(std::wstring_view query) noexcept
{
    if (query.empty() || query.size() > 3 || query.front() == L'0')
        return 0;
    int number = 0;
    for (const auto ch : query)
    {
        if (ch < L'0' || ch > L'9')
            return 0;
        number = number * 10 + (ch - L'0');
    }
    return number;
}

bool containsTerms(std::wstring_view title, std::wstring_view query) noexcept
{
    constexpr DWORD flags = FIND_FROMSTART | NORM_IGNORECASE | NORM_IGNORENONSPACE;
    bool found = false;
    while (!query.empty())
    {
        const auto term = query.substr(0, query.find(L' '));
        if (!term.empty())
        {
            if (FindNLSStringEx(L"pt-BR", flags, title.data(), static_cast<int>(title.size()),
                                term.data(), static_cast<int>(term.size()), nullptr, nullptr, nullptr, 0) < 0)
                return false;
            found = true;
        }
        query.remove_prefix(term.size());
        if (!query.empty())
            query.remove_prefix(1);
    }
    return found;
}

struct Row
{
    MSAAMENUINFO name{};
    int action{};
    std::wstring title, hint, spoken;
    bool divider{}, checked{}, detail{}, bookmark{};
    std::uint8_t pageLength{};
    std::int16_t volume{-1};
    std::vector<Row> children;
    bool tab() const noexcept
    {
        return action >= SelectTab && action < CloseTab;
    }
    bool matches(std::wstring_view prefix) const noexcept
    {
        if (!action || title.empty() || prefix.empty())
            return false;
        // Both the visible prefix (group or pin) and page title are searchable.
        auto starts = [&](const wchar_t *text) {
            const auto n = static_cast<int>(prefix.size());
            return CompareStringOrdinal(text, n, prefix.data(), n, TRUE) == CSTR_EQUAL;
        };
        return (prefix.size() <= title.size() && starts(title.data())) ||
               (prefix.size() <= pageLength && pageLength < title.size() &&
                starts(title.data() + (title.size() - pageLength)));
    }
    float height() const noexcept
    {
        const float body = action == UpdateOnExit ? 74.f : !action ? 60.f : detail ? 52.f
                           : tab() || action >= 10000 ? 38.f : 31.f;
        return body + (divider ? 7.f : 0.f);
    }
};
using Rows = std::vector<Row>;

std::optional<bool> readingChoice(int value) noexcept
{
    if (value == 0 || value == 1)
        return value == 1;
    return std::nullopt;
}

Rows build(int kind, std::optional<bool> preference)
{
    Rows rows;
    rows.reserve(kind == ListTabs ? ui.tabs.size() : 14);
    auto add = [&](int id, std::wstring title, std::wstring hint = L"", bool divider = false,
                   bool checked = false, bool detail = false) {
        rows.push_back({{}, id, std::move(title), std::move(hint), {}, divider, checked, detail});
    };
    auto addGroupEdges = [&](int i) {
        // A tab menu can be opened on any member, including the last one.
        const auto &group = ui.tabs[i].group;
        if (!group || i < ui.pinCount)
            return;
        const auto &first = ui.tabs[ui.pinCount].group;
        const auto &last = ui.tabs.back().group;
        if (!first || first->id != group->id)
            add(groupFirst, L"Mover grupo para o início");
        if (!last || last->id != group->id)
            add(groupLast, L"Mover grupo para o fim");
    };
    if (kind == PowerMode)
    {
        add(0, L"VectraFlux 3.0", L"Escolha um modo para esta sessão");
        const wchar_t *notes[]{L"Suspende ou libera abas inativas mais cedo",
                               L"Prioriza as abas que você usa com frequência",
                               L"Mantém mais abas prontas para retomar"};
        for (int i = 0; i < 3; ++i)
            add(Economy + i, modes[i], notes[i], false, ui.mode == i, true);
    }
    else if (kind == ListTabs)
    {
        for (int i = 0; i < static_cast<int>(ui.tabs.size()); ++i)
        {
            const auto &tab = ui.tabs[i];
            auto title = (tab.flags & 4096) ? std::wstring(((tab.flags >> 13) & 3) ? L"VectraVPN · Tor"
                                                                                   : L"VectraVPN · WARP")
                                            : tab.title.substr(0, 100);
            if (!title.empty() && IS_HIGH_SURROGATE(title.back()))
                title.pop_back();
            if (title.empty())
                title = L"Página";
            const auto pageLength = static_cast<std::uint8_t>(title.size()); // At most 100 UTF-16 units.
            // Solo overrides the stored mute preference until the mix ends.
            // Quiet also applies to future views, including unloaded tabs.
            const int sound = ui.showSound(i) ? tab.flags : 0;
            const wchar_t *state = tab.flags & gameTab       ? L"Modo Jogo"
                                   : tab.flags & splitTab    ? L"Tela dividida"
                                   : sound & focusedSound    ? L"Som exclusivo"
                                   : sound & suppressedSound ? L"Som em outra aba"
                                   : sound & mutedSound      ? L"Silenciada"
                                   : sound & playingSound    ? L"Tocando"
                                   : tab.flags & 64          ? L"Recarrega ao abrir"
                                   : tab.flags & 1           ? L"Suspensa"
                                   : tab.flags & 16          ? L"Em espera"
                                   : tab.flags & 2           ? L"Protegida"
                                   : tab.flags & 8           ? L"Leitura"
                                                             : L"";
            if (tab.group)
                title = tab.group->name + L"  ·  " + title;
            if (tab.flags & pinnedTab)
                title = L"Fixada  ·  " + title;
            add(SelectTab + i, std::move(title), state, false, i == ui.active);
            rows.back().pageLength = pageLength;
        }
    }
    else if (kind >= GroupMenu && kind < GroupMenu + int(ui.tabs.size()))
    {
        const int i = kind - GroupMenu;
        const auto &tab = ui.tabs[i];
        if (!tab.group || !ui.groups)
            return rows;
        add(FoldGroup, tab.group->collapsed ? L"Expandir grupo" : L"Recolher grupo", tab.group->name);
        add(AddInGroup, L"Nova aba no grupo");
        if (!(tab.flags & 4) && !ui.privacy())
            add(EditGroup, L"Editar nome e cor");
        if (i > ui.pinCount)
            add(GroupLeft, L"Mover grupo à esquerda");
        if (i + ui.groups->counts[i] < int(ui.tabs.size()))
            add(GroupRight, L"Mover grupo à direita");
        addGroupEdges(i);
        add(BreakGroup, L"Desagrupar sem fechar", L"", true);
    }
    else if (kind >= TabMenu && kind < TabMenu + int(ui.tabs.size()))
    {
        const int i = kind - TabMenu;
        const auto &tab = ui.tabs[i];
        const bool common = !ui.privacy() && !ui.site[0] && !(tab.flags & (4 | 4096));
        const bool pinned = (tab.flags & pinnedTab) != 0;
        if (common)
            add(PinTab, pinned ? L"Desafixar aba" : L"Fixar aba");
        if (!tab.group)
            add(AddAdjacent, pinned ? L"Nova aba após as fixadas" : L"Nova aba à direita");
        if (common && (tab.flags & canDuplicate))
            add(DuplicateTab, L"Duplicar aba");
        if (common && (tab.flags & canSave))
            add(SaveTab, L"Salvar aba nos favoritos");
        if (common)
        {
            if (tab.flags & canPair)
                add(SplitTab, tab.flags & splitTab ? L"Encerrar divisão" : L"Dividir tela…", L"", true);
            if (tab.flags & (canPair | gameTab))
                add(GameMode, L"Modo Jogo…", tab.flags & gameTab ? L"Em foco" : L"");
            add(WorkMode, L"Trabalho…", L"", !(tab.flags & (canPair | gameTab)));
        }
        if (common && (tab.flags & hasSoundControl))
        {
            add(TabVolume, L"Volume da aba…", L"", true);
            if (!(tab.flags & suppressedSound))
                add(ToggleTabSound, (tab.flags & (mutedSound | focusedSound)) == mutedSound
                                        ? L"Reativar som da aba"
                                        : L"Silenciar aba");
            add(FocusTabSound, tab.flags & focusedSound ? L"Ouvir todas as abas" : L"Ouvir só esta aba");
        }
        Rows primary;
        primary.swap(rows);
        if (tab.group)
        {
            add(FoldGroup, tab.group->collapsed ? L"Expandir grupo" : L"Recolher grupo", tab.group->name,
                !rows.empty());
            add(AddInGroup, L"Nova aba no grupo");
            if (!(tab.flags & 4) && !ui.privacy())
                add(EditGroup, L"Editar nome e cor");
            addGroupEdges(i);
            add(LeaveGroup, L"Remover aba do grupo");
            add(BreakGroup, L"Desagrupar sem fechar");
        }
        if (!pinned)
            add(NewGroup, L"Criar grupo com esta aba", L"", !rows.empty());
        for (int j = ui.pinCount; !pinned && j < int(ui.tabs.size()); ++j)
        {
            const auto &g = ui.tabs[j].group;
            if (!g || ((tab.flags ^ ui.tabs[j].flags) & 4) || (tab.group && tab.group->id == g->id) ||
                (j && ui.tabs[j - 1].group && ui.tabs[j - 1].group->id == g->id))
                continue;
            add(JoinGroup + j, L"Adicionar a " + g->name);
        }
        const int begin = pinned ? 0 : ui.pinCount;
        const int end = pinned ? ui.pinCount : int(ui.tabs.size());
        if (i > begin)
            add(MoveLeft, L"Mover à esquerda", i == ui.active ? L"Ctrl+Shift+PgUp" : L"", !rows.empty());
        if (i + 1 < end)
            add(MoveRight, L"Mover à direita", i == ui.active ? L"Ctrl+Shift+PgDn" : L"",
                i == begin && !rows.empty());
        if (i > begin + 1)
            add(MoveFirst, L"Mover para o início");
        if (i + 2 < end)
            add(MoveLast, L"Mover para o fim");
        primary.swap(rows);
        if (!primary.empty())
        {
            add(ArrangeTab, pinned ? L"Mover aba fixada" : L"Grupos e posição", L"", !rows.empty());
            rows.back().children = std::move(primary);
        }
        if (common && ui.restoreTabs)
            add(ReopenTab, L"Reabrir aba fechada", L"Ctrl+Shift+T", true);
        if (preference.value_or(false))
            add(ReleaseMemory, L"Liberar memória da aba", L"A página será recarregada ao voltar", true, false, true);
        add(Close, L"Fechar aba", i == ui.active ? L"Ctrl+W" : L"", !preference.value_or(false));
    }
    else
    {
        const bool regular = !ui.reader() && !ui.privacy();
        const bool document = !ui.home && !ui.page;
        if (ui.updateVersion[0])
        {
            std::wstring title = std::wstring(L"Versão ") + ui.updateVersion + L" verificada";
            std::wstring hint = ui.installedCopy
                ? (ui.updateSelected ? L"Atualizar ao fechar · Desmarque para adiar" : L"Adiada · Marque para atualizar ao fechar")
                : (ui.updateSelected ? L"Abrir o instalador ao fechar" : L"Marque para abrir o instalador ao fechar");
            add(UpdateOnExit, std::move(title), std::move(hint), false, ui.updateSelected, true);
        }
        add(Normal, regular ? L"Nova aba" : L"Nova aba comum", !ui.privacy() ? L"Ctrl+T" : L"");
        add(Private, L"Nova aba privada", L"Ctrl+Shift+N");
        if (!ui.page && !ui.site[0])
            add(Organize, L"Organizar abas", L"Shift+F10");
        if (!ui.page && !ui.site[0] && !ui.privacy())
        {
            add(GameMode, L"Modo Jogo…", ui.tabs[ui.active].flags & gameTab ? L"Em foco" : L"", true);
            add(WorkMode, L"Trabalho…");
        }
        if (!ui.privacy() && ui.home)
            add(NewReader, ui.reader() ? L"Sair da leitura" : L"Modo de leitura", L"Ctrl+Shift+L");
        if (!ui.site[0])
        {
            // Count only when the menu opens. The strip already has these
            // flags, so this needs neither timers nor process inspection.
            std::wstring summary;
            auto count = [&](int mask, const wchar_t *one, const wchar_t *many) {
                const auto n = std::count_if(ui.tabs.begin(), ui.tabs.end(),
                                             [mask](const Tab &tab) { return (tab.flags & mask) != 0; });
                if (n)
                {
                    if (!summary.empty())
                        summary += L"  ·  ";
                    summary += std::to_wstring(n) + (n == 1 ? one : many);
                }
            };
            count(1, L" suspensa", L" suspensas");
            count(64, L" liberada", L" liberadas");
            count(16, L" em espera", L" em espera");
            const bool detail = !summary.empty();
            add(ListTabs, L"Abas abertas  ·  " + std::to_wstring(ui.tabs.size()), std::move(summary),
                false, false, detail);
        }
        if (document && !ui.privacy())
        {
            if (regular && !ui.site[0] && (ui.tabs[ui.active].flags & 128))
                add(InstallSite, L"Instalar como aplicativo");
            if (ui.bookButton())
                add(Alternate, ui.reader() ? L"Voltar ao site" : L"Modo de leitura", L"F9", true);
            if (preference.has_value())
                add(PreferReading, L"Preferir leitura neste site",
                    L"Novas abas nesta sessão · sem SmartScreen", false, *preference, true);
        }
        if (document && !ui.reader())
            add(Protect, L"Manter aba acordada", L"Ctrl+Shift+P", ui.privacy(),
                (ui.tabs[ui.active].flags & 2) != 0);
        if (regular && document)
        {
            add(Snapshot, L"Capturar tela", L"Ctrl+Shift+S", true);
            add(PrintPage, L"Imprimir ou salvar PDF", L"Ctrl+P");
        }
        if (!ui.privacy())
        {
            if (document)
                add(Bookmark, L"Salvar nos favoritos", L"Ctrl+D");
            add(Favorites, L"Favoritos", L"Ctrl+Shift+O", !document);
            add(Extensions, L"Extensões");
        }
        add(Settings, L"Configurações", L"Ctrl+,", true);
        add(SiteAppearance, L"Visual dos sites");
        if (document && !ui.reader())
            add(SiteControls, L"Dados e permissões do site");
        add(Downloads, L"Downloads", L"Ctrl+J");
        add(Protection, L"AdBlock e filtros", L"Ctrl+Shift+B", true);
        if (!ui.vpn())
            add(Dns, L"Escolher DNS", L"Ctrl+Shift+D");
        if (ui.vpn())
            add(Vpn, L"VectraVPN", ui.torStatus() ? L"Tor" : L"Cloudflare");
        else
        {
            add(TorTab, L"VectraVPN · Tor", L"Sem instalar");
            add(Vpn, L"Cloudflare WARP", L"Opcional");
        }
        add(PrivacyInfo, L"Privacidade e dados");
        add(PowerMode, L"Uso de recursos", modes[ui.mode], true);
        if (regular && !ui.page && !ui.site[0] &&
            std::any_of(ui.tabs.begin(), ui.tabs.end(), [](const Tab &tab) {
                return &tab != &ui.tabs[ui.active] && (tab.flags & (1 | 4)) == 1;
            }))
            add(ReleaseGroup, L"Liberar abas suspensas…");
        if (motionAllowed())
            add(ToggleMotion, L"Animações leves", L"", false, ui.tabMotion.enabled);
        add(Close, L"Fechar aba", L"Ctrl+W", true);
    }
    return rows;
}

void icon(Canvas &c, int action, float x, float y)
{
    const art::C ink = action == Close ? 0xffffb7bf : ice;
    auto stroke = [&](float x1, float y1, float x2, float y2) {
        c.line(x + x1, y + y1, x + x2, y + y2, ink, 1.55f);
    };
    switch (action)
    {
    case Normal:
        stroke(-6, 0, 6, 0);
        stroke(0, -6, 0, 6);
        break;
    case Private:
    case SiteControls:
        c.lock(x, y, .88f, lilac);
        break;
    case TorTab:
    case Vpn:
        c.globe(x, y, mint);
        break;
    case Favorites:
    case Bookmark:
    case SaveTab:
        stroke(-5, -6, 5, -6);
        stroke(-5, -6, -5, 7);
        stroke(5, -6, 5, 7);
        stroke(-5, 7, 0, 3);
        stroke(0, 3, 5, 7);
        break;
    case Snapshot:
        for (float i : {-1.f, 1.f})
            for (float j : {-1.f, 1.f})
            {
                stroke(7 * i, 5 * j, 3 * i, 5 * j);
                stroke(7 * i, 5 * j, 7 * i, j);
            }
        c.dot(x, y, 2, mint);
        break;
    case PrintPage:
        c.box(x - 7, y - 3, 14, 8, 2, surface, ink);
        stroke(-4, -6, 4, -6);
        stroke(-4, 1, 4, 1);
        stroke(-4, 7, 4, 7);
        break;
    case Extensions:
        for (float i : {-1.f, 1.f})
            for (float j : {-1.f, 1.f})
                c.dot(x + 4 * i, y + 4 * j, 2.8f, i + j > 0 ? mint : ink);
        break;
    case PreferReading:
    case NewReader:
        c.book(x, y, .72f);
        break;
    case Alternate:
        stroke(-6, 6, 6, -6);
        stroke(-3, -6, 6, -6);
        stroke(6, -6, 6, 3);
        break;
    case UpdateOnExit:
        stroke(0, -6, 0, 6);
        stroke(-5, -1, 0, -6);
        stroke(5, -1, 0, -6);
        break;
    case InstallSite:
        stroke(-7, -6, 7, -6);
        stroke(-7, -6, -7, 5);
        stroke(-7, 5, -1, 5);
        stroke(7, -6, 7, -2);
        stroke(1, 4, 8, 4);
        stroke(4.5f, .5f, 4.5f, 7.5f);
        break;
    case Downloads:
        c.download(x, y, .86f, ink);
        break;
    case Protection:
        c.shield(x, y, .84f, mint);
        break;
    case Dns:
        c.globe(x, y, ink);
        break;
    case Settings:
        stroke(-7, -4, 7, -4);
        stroke(-7, 4, 7, 4);
        c.dot(x - 3, y - 4, 2.6f, ink);
        c.dot(x + 3, y + 4, 2.6f, ink);
        break;
    case SiteAppearance:
        c.box(x - 8, y - 6, 16, 12, 2, surface, ink);
        stroke(-7, -2, 7, -2);
        c.box(x - 5.5f, y, 4, 4, 1, mint);
        c.box(x + 1.5f, y, 4, 4, 1, lilac);
        break;
    case PrivacyInfo: {
        art::Pen pen(art::Color(ink), 1.4f);
        c.g.DrawEllipse(&pen, x - 7, y - 7, 14.f, 14.f);
        c.dot(x, y - 3, 1.f, ink);
        stroke(0, 0, 0, 3.2f);
        break;
    }
    case SplitTab:
        c.box(x - 7, y - 6, 14, 12, 2, surface, ink);
        stroke(0, -6, 0, 6);
        break;
    case GameMode:
        c.box(x - 8, y - 5, 16, 11, 4, surface, ink);
        stroke(-5.5f, .5f, -1.5f, .5f);
        stroke(-3.5f, -1.5f, -3.5f, 2.5f);
        c.dot(x + 3, y + 1.5f, 1, mint);
        c.dot(x + 5, y - 1, 1, mint);
        break;
    case WorkMode:
        c.box(x - 3, y - 7, 6, 4, 1, surface, ink);
        c.box(x - 7, y - 4, 14, 10, 2, surface, ink);
        stroke(-7, 0, 7, 0);
        stroke(0, -1, 0, 2);
        break;
    case PinTab:
        c.pin(x, y, 1.f, ink);
        break;
    case FoldGroup:
    case LeaveGroup:
    case BreakGroup:
        c.box(x - 7, y - 5, 14, 10, 3, surface, lilac);
        if (action == FoldGroup)
            stroke(-3, 0, 3, 0);
        else if (action == LeaveGroup)
            c.arrow(x + 4, y, .7f, ink);
        else
            stroke(0, -5, 0, 5);
        break;
    case EditGroup:
        stroke(-6, 3, 3, -6);
        stroke(3, -6, 6, -3);
        stroke(6, -3, -3, 6);
        stroke(-3, 6, -6, 6);
        stroke(-6, 6, -6, 3);
        break;
    case GroupLeft:
    case GroupRight:
    case groupFirst:
    case groupLast:
    case MoveFirst:
    case MoveLast:
    case MoveLeft:
    case MoveRight: {
        const bool left = action == MoveLeft || action == MoveFirst ||
                          action == GroupLeft || action == groupFirst;
        const float direction = left ? -1.f : 1.f;
        c.arrow(x, y, direction * .84f, ink);
        if (action == MoveFirst || action == MoveLast || action == groupFirst || action == groupLast)
            stroke(8 * direction, -5, 8 * direction, 5);
        break;
    }
    case Protect:
        c.shield(x, y, .84f, ink);
        break;
    case TabVolume:
        for (int i = -1; i <= 1; ++i)
        {
            const float h = i < 0 ? 3.f : i == 0 ? 6.f : 4.5f;
            stroke(i * 5.f, -h, i * 5.f, h);
        }
        break;
    case ToggleTabSound:
    case FocusTabSound:
        c.speaker(x, y, false, action == FocusTabSound, action == FocusTabSound ? 0xffd1b8ff : mint);
        break;
    case ReleaseGroup:
    case ReleaseMemory:
        c.clock(x, y, mint);
        break;
    case ReopenTab:
        stroke(-6, -1, -1, -6);
        stroke(-6, -1, -1, 4);
        stroke(-6, -1, 6, -1);
        stroke(6, -1, 6, 6);
        break;
    case ToggleMotion:
        stroke(-7, -5, -2, 0);
        stroke(-2, 0, -7, 5);
        stroke(1, -5, 6, 0);
        stroke(6, 0, 1, 5);
        break;
    case PowerMode:
    case Economy:
    case Adaptive:
    case Fast:
        c.gauge(x, y, action == PowerMode ? ui.mode : action - Economy);
        break;
    case Organize:
    case ArrangeTab:
    case ListTabs:
    case DuplicateTab:
        c.box(x - 4, y - 7, 11, 11, 2, surface, ink);
        c.box(x - 7, y - 4, 11, 11, 2, surface, ink);
        break;
    case Close:
        stroke(-4.5f, -4.5f, 4.5f, 4.5f);
        stroke(4.5f, -4.5f, -4.5f, 4.5f);
        break;
    default:
        if (action >= JoinGroup && action < JoinGroup + int(ui.tabs.size()) &&
            ui.tabs[action - JoinGroup].group)
            c.dot(x, y, 5, groupColors[ui.tabs[action - JoinGroup].group->color]);
        else if (action == AddAdjacent || action == AddInGroup || action == NewGroup)
        {
            stroke(-5, 0, 5, 0);
            stroke(0, -5, 0, 5);
        }
        else
            c.box(x - 6, y - 5, 12, 10, 3, surface, ink);
        break;
    }
}

void draw(Canvas &c, const Row &row, float x, float y, float w, bool selected)
{
    art::SolidBrush bg{art::Color(surface)};
    c.g.FillRectangle(&bg, x, y, w, row.height() + 1);
    if (row.divider)
    {
        c.line(x + 15, y + 4, x + w - 15, y + 4, rule, 1);
        y += 7;
    }
    const float height = row.height() - (row.divider ? 7.f : 0.f), mid = y + height / 2;
    if (!row.action)
    {
        const float inset = row.bookmark ? 52.f : 17.f;
        c.box(x + 5, y + 4, w - 10, height - 8, 12, 0xff16243d);
        if (row.bookmark)
        {
            c.box(x + 13, mid - 15, 30, 30, 10, 0xff213452);
            icon(c, Bookmark, x + 28, mid);
        }
        c.label(row.title.c_str(), x + inset, y + (row.hint.empty() ? 16.f : 6.f), w - inset - 14, 26, 15,
                ice, false, false, L"Segoe UI Semibold");
        c.label(row.hint.c_str(), x + inset, y + 29, w - inset - 14, 20, 12.5f, subtle, false, false);
        return;
    }
    if (row.action == UpdateOnExit)
    {
        const auto accent = row.checked ? mint : 0xffffcf90;
        c.box(x + 6, y + 5, w - 12, height - 10, 13, selected ? 0xff253e61 : 0xff192a45,
              selected ? 0xffa9d4ff : 0xff314666);
        c.dot(x + 33, mid, 16, 0xff101d34);
        icon(c, row.action, x + 33, mid);
        c.label(row.title.c_str(), x + 59, mid - 23, w - 114, 23, 14, accent,
                false, false, L"Segoe UI Semibold");
        c.label(row.hint.c_str(), x + 59, mid, w - 76, 22, 12.5f, art::white, false, false);
        c.box(x + w - 48, mid - 19, 30, 16, 8, row.checked ? accent : 0xff697995);
        c.dot(x + w - (row.checked ? 26 : 40), mid - 11, 5, row.checked ? surface : art::white);
        return;
    }
    if (selected || row.checked)
        c.box(x + 5, y + 3, w - 10, height - 6, 10, selected ? 0xff273f64 : 0xff182e43,
              selected ? ice : 0xff27465b);
    if (row.tab())
    {
        c.box(x + 12, mid - 11, 30, 22, 8, row.checked ? mint : 0xff21314d);
        c.label(std::to_wstring(row.action - SelectTab + 1).c_str(), x + 12, mid - 12, 30, 23, 12,
                row.checked ? surface : ice, false, true, L"Segoe UI Semibold");
    }
    else if (row.action < 10000)
        icon(c, row.action, x + 23, mid);
    if (row.checked)
    {
        // Keep titles, numbers and icons aligned when the selection changes.
        c.line(x + w - 29, mid, x + w - 25, mid + 4, mint, 2);
        c.line(x + w - 25, mid + 4, x + w - 17, mid - 5, mint, 2);
        w -= 24;
    }
    if (row.volume >= 0)
    {
        // All rows share the same scale and 100% marker, even the checked one.
        const float left = x + 80, length = 164;
        const auto color = row.volume > 100 ? 0xffffc387 : mint;
        c.box(left, mid - 2, length, 4, 2, 0xff344664);
        if (row.volume)
            c.box(left, mid - 2, length * row.volume / 500.f, 4, 2, color);
        c.line(left + length / 5, mid - 5, left + length / 5, mid + 5, ice, 1.3f);
    }
    const float inset = row.tab() ? 50.f : row.action >= 10000 ? 17.f : 41.f;
    const bool more = row.action == PowerMode;
    const bool shortcut = !row.detail && !row.tab() && row.action != FoldGroup &&
                          (row.hint.starts_with(L"Ctrl+") || row.hint == L"F9" || row.action == Organize);
    const float key = row.action == MoveLeft || row.action == MoveRight ? 116.f
                      : row.hint.size() > 6 ? 90.f : row.hint.size() > 2 ? 57.f : 32.f;
    const float space = row.action == ListTabs ? 99.f : row.detail || row.hint.empty() ? 0.f
                                                   : shortcut ? key + 9 : 124.f;
    c.label(row.title.c_str(), x + inset, y + (row.detail ? 3.f : -1.f), w - inset - 14 - space,
            row.detail ? 24.f : height, 14, row.checked ? mint : row.action == Close ? 0xffffc9d0 : art::white,
            false, false,
            row.detail || row.checked ? L"Segoe UI Semibold" : L"Segoe UI");
    if (row.detail)
        c.label(row.hint.c_str(), x + inset, y + 24, w - inset - 14, 22, 12.5f, subtle,
                false, false);
    if (shortcut || row.action == ListTabs)
    {
        const float width = row.action == ListTabs ? 90.f : key;
        const float left = x + w - width - 15;
        const float center = row.detail ? y + 15 : mid;
        c.box(left, center - 10, width, 20, 8, selected ? 0xff1a2e4d : 0xff192842,
              selected ? 0xff7893c7 : 0xff32496a);
        c.label(row.action == ListTabs ? L"Ctrl+Shift+A" : row.hint.c_str(),
                left, center - 12, width, 23, 12, 0xffd2e2ff);
    }
    else if (more)
    {
        const art::C ink = ui.mode == 0 ? mint : ui.mode == 1 ? art::blue : 0xffffcb93;
        constexpr float badge = 96.f;
        c.box(x + w - badge - 31, mid - 10, badge, 20, 8, 0xff1f3550);
        c.label(row.hint.c_str(), x + w - badge - 31, mid - 11, badge, 21, 12, ink, false, true,
                L"Segoe UI Semibold");
    }
    else if (!row.detail && !row.hint.empty())
        c.label(row.hint.c_str(), x + w - space - 15, y - 1, space, height, 12, row.tab() ? lilac : subtle,
                false, false, L"Segoe UI", true);
    if (more || row.action == ArrangeTab)
    {
        c.line(x + w - 20, mid - 4, x + w - 16, mid, subtle);
        c.line(x + w - 16, mid, x + w - 20, mid + 4, subtle);
    }
}

struct Popup
{
    Rows rows;
    std::vector<std::unique_ptr<Popup>> children;
    HBRUSH brush{};
    HMENU handle{};
    bool attached{};
    const float width;
    explicit Popup(Rows entries, int kind = 0)
        : rows(std::move(entries)), handle(CreatePopupMenu()), width(widthFor(kind))
    {
    }
    Popup(const Popup &) = delete;
    Popup &operator=(const Popup &) = delete;
    ~Popup()
    {
        // DestroyMenu also destroys every attached submenu. Keep all brushes
        // and MSAA strings alive until Windows has released the menu tree.
        if (handle && !attached)
            DestroyMenu(handle);
        if (brush)
            DeleteObject(brush);
    }
    bool populate()
    {
        if (!handle || rows.empty())
            return false;
        HIGHCONTRAST hc{sizeof(hc)};
        bool custom = SystemParametersInfo(SPI_GETHIGHCONTRAST, sizeof(hc), &hc, 0) &&
                      !(hc.dwFlags & HCF_HIGHCONTRASTON);
        if (custom)
        {
            brush = CreateSolidBrush(art::Color(surface).ToCOLORREF());
            MENUINFO info{sizeof(info)};
            info.fMask = MIM_STYLE | MIM_BACKGROUND;
            info.dwStyle = MNS_NOCHECK;
            info.hbrBack = brush;
            custom = brush && SetMenuInfo(handle, &info);
            if (!custom && brush)
            {
                DeleteObject(brush);
                brush = nullptr;
            }
        }
        for (auto &row : rows)
        {
            if (row.tab())
                row.spoken = std::to_wstring(row.action - SelectTab + 1) + L" · " + row.title;
            else
                row.spoken = row.title;
            if (!row.hint.empty())
                row.spoken += L"\t" + row.hint;
            if (row.action == ListTabs)
                row.spoken += row.hint.empty() ? L"\tCtrl+Shift+A" : L" · Ctrl+Shift+A";
            UINT flags = row.checked ? MF_CHECKED : MF_UNCHECKED;
            if (!row.action)
                flags |= MF_GRAYED;
            UINT_PTR id = row.action;
            if (!row.children.empty())
            {
                auto &child = children.emplace_back(std::make_unique<Popup>(std::move(row.children)));
                if (!child->populate())
                    return false;
                id = reinterpret_cast<UINT_PTR>(child->handle);
                flags |= MF_POPUP;
            }
            if (custom)
            {
                // Windows accessibility reads this prefix while the native
                // popup is live. Neither strings nor rows move after this point.
                row.name = {MSAA_MENU_SIG, static_cast<DWORD>(row.spoken.size()), row.spoken.data()};
                if (!AppendMenu(handle, flags | MF_OWNERDRAW, id, reinterpret_cast<LPCWSTR>(&row.name)))
                    return false;
            }
            else
            {
                if (row.divider && !AppendMenu(handle, MF_SEPARATOR, 0, nullptr))
                    return false;
                // Escape the Windows mnemonic marker without dropping literal ampersands.
                if (row.spoken.find(L'&') != std::wstring::npos)
                {
                    std::wstring escaped;
                    escaped.reserve(row.spoken.size());
                    for (wchar_t ch : row.spoken)
                    {
                        if (ch == L'&')
                            escaped += L'&';
                        escaped += ch;
                    }
                    row.spoken.swap(escaped);
                }
                if (!AppendMenu(handle, flags | MF_STRING, id, row.spoken.c_str()))
                    return false;
            }
            if (flags & MF_POPUP)
                children.back()->attached = true;
        }
        return true;
    }

    const Row *lookup(ULONG_PTR key) const noexcept
    {
        for (const auto &row : rows)
            if (reinterpret_cast<ULONG_PTR>(&row.name) == key)
                return &row;
        for (const auto &child : children)
            if (auto row = child->lookup(key))
                return row;
        return nullptr;
    }

    bool accepts(int action) const noexcept
    {
        if (!action || action == ArrangeTab)
            return false;
        for (const auto &row : rows)
            if (row.action == action)
                return true;
        for (const auto &child : children)
            if (child->accepts(action))
                return true;
        return false;
    }

    const Popup *find(HMENU target) const noexcept
    {
        if (target == handle)
            return this;
        for (const auto &child : children)
            if (auto menu = child->find(target))
                return menu;
        return nullptr;
    }

    LRESULT selectMatch(std::wstring_view prefix) const noexcept
    {
        // Cycle repeated initials. Even a unique match such as "Fechar aba"
        // must wait for explicit confirmation with Enter.
        const UINT count = static_cast<UINT>(rows.size());
        const bool tabs = count && rows.front().tab();
        // An absent number may be outside a scrolling preview, so never
        // interpret it as a fragment of a different tab's title.
        if (const int number = tabs ? tabNumber(prefix) : 0)
        {
            for (UINT i = 0; i < count; ++i)
                if (rows[i].action == SelectTab + number - 1)
                    return MAKELRESULT(i, MNC_SELECT);
            return MNC_IGNORE;
        }
        UINT first = count;
        bool next = false;
        for (UINT i = 0; i < count; ++i)
        {
            if (!rows[i].matches(prefix))
                continue;
            if (next || prefix.size() > 1)
                return MAKELRESULT(i, MNC_SELECT);
            if (first == count)
                first = i;
            MENUITEMINFO info{sizeof(info)};
            info.fMask = MIIM_STATE;
            next = GetMenuItemInfo(handle, i, TRUE, &info) && (info.fState & MFS_HILITE);
        }
        if (first != count)
            return MAKELRESULT(first, MNC_SELECT);
        // Only fall back after checking every initial, title and group prefix.
        if (tabs && prefix.size() > 1)
        {
            for (UINT i = 0; i < count; ++i)
                if (containsTerms(rows[i].title, prefix))
                    return MAKELRESULT(i, MNC_SELECT);
        }
        return MNC_IGNORE;
    }

    // Search only while this menu is tracking. No timers or heap allocations
    // in WM_MENUCHAR. Other menus keep cycling by initial.
    mutable std::array<wchar_t, 32> typed{};
    mutable std::size_t length{};
    mutable ULONGLONG lastKey{};
    LRESULT selectInitial(wchar_t letter) const noexcept
    {
        if (rows.empty() || !rows.front().tab())
            return selectMatch({&letter, 1});
        const auto now = GetTickCount64();
        if (now - lastKey > 1000)
            length = 0;
        lastKey = now;
        if (letter == L'\b' && length)
            return selectMatch({typed.data(), --length});
        if (letter < L' ')
            return MNC_IGNORE;
        if (length && length < typed.size())
        {
            typed[length++] = letter;
            const auto hit = selectMatch({typed.data(), length});
            if (hit != MNC_IGNORE)
                return hit;
            // A scrolling menu preview may start past both the first digit
            // and the first two digits. Keep a numeric prefix through the
            // third key instead of falling back to an unrelated single tab.
            if (tabNumber({typed.data(), length}))
                return MNC_IGNORE;
        }
        typed[0] = letter;
        length = 1;
        return selectMatch({typed.data(), length});
    }
};
const Popup *live{};
} // namespace popup

bool menuMessage(UINT msg, LPARAM lp) noexcept
{
    if (!popup::live || !lp)
        return false;
    if (msg == WM_MEASUREITEM)
    {
        auto &m = *reinterpret_cast<MEASUREITEMSTRUCT *>(lp);
        const auto *row = m.CtlType == ODT_MENU ? popup::live->lookup(m.itemData) : nullptr;
        if (!row)
            return false;
        m.itemHeight = ui.px(row->height());
        m.itemWidth = ui.px(popup::live->width);
        return true;
    }
    if (msg == WM_DRAWITEM)
    {
        const auto &d = *reinterpret_cast<DRAWITEMSTRUCT *>(lp);
        const auto *row = d.CtlType == ODT_MENU ? popup::live->lookup(d.itemData) : nullptr;
        if (!row)
            return false;
        try
        {
            Canvas c(d.hDC, ui.scale);
            const RECT &r = d.rcItem;
            popup::draw(c, *row, float(r.left) / ui.scale, float(r.top) / ui.scale,
                        float(r.right - r.left) / ui.scale, (d.itemState & ODS_SELECTED) != 0);
            return true;
        }
        catch (...)
        {
            return false;
        }
    }
    return false;
}

int trackPopup(int kind, popup::Rows rows)
{
    if (popup::live || ui.locked || static_cast<size_t>(ui.active) >= ui.tabs.size())
        return 0;
    popup::Popup list(std::move(rows), kind);
    if (!list.populate())
        return -1;
    float right = std::max(list.width + 10, ui.toolEdge() - 8);
    if (kind >= TabMenu && kind < GroupMenu + int(ui.tabs.size()))
    {
        const int index = kind - (kind >= GroupMenu ? GroupMenu : TabMenu);
        for (const auto &hit : ui.hits)
            if (hit.action == SelectTab + index || hit.action == GroupHeader + index)
            {
                right = std::min(right, hit.x + list.width);
                break;
            }
    }
    if (kind == ListTabs)
        right = std::max(list.width + 10, ui.dnsLeft() - 11);
    else if (kind == PowerMode && ui.toolEdge() >= 865)
        right = ui.toolEdge() - 190;
    const bool sitePanel = kind == SiteControls && !ui.home && !ui.appBar();
    if (sitePanel)
        right = std::min(right, ui.x + list.width);
    POINT point{ui.px(right), ui.px(sitePanel ? ui.y + addressH + 4 : 43.f)};
    if (!ClientToScreen(ui.panel, &point))
        return -1;
    popup::live = &list;
    int choice =
        TrackPopupMenuEx(list.handle, TPM_RETURNCMD | TPM_RIGHTALIGN, point.x, point.y, ui.root, nullptr);
    popup::live = nullptr;
    if (ui.locked)
        return 0;
    return list.accepts(choice) ? choice : 0;
}

int showPopup(int kind, std::optional<bool> preference)
{
    return trackPopup(kind, popup::build(kind, preference));
}

struct ChoiceRow
{
    const wchar_t *title, *hint;
    std::int32_t action, flags;
};
static_assert(sizeof(ChoiceRow) == 24 && alignof(ChoiceRow) == 8);

// Strings belong to the UI thread caller. Copy before entering the Windows
// menu loop, which can dispatch paint messages until the menu is dismissed.
extern "C" int vh_choices(const ChoiceRow *items, std::size_t count) noexcept
{
    if (!items || !count || count > 64)
        return -1;
    try
    {
        popup::Rows rows;
        rows.reserve(count);
        for (std::size_t i = 0; i < count; ++i)
        {
            const auto &item = items[i];
            if (!item.title || !item.hint || item.action < 0 || item.action > 64)
                return -1;
            const int action = item.action ? item.action + 10000 : 0;
            rows.push_back({{},
                            action,
                            item.title,
                            item.hint,
                            {},
                            bool(item.flags & 1),
                            bool(item.flags & 2),
                            bool(item.flags & 4),
                            bool(item.flags & 8)});
            if (item.flags & 16)
                rows.back().volume = static_cast<std::int16_t>(std::clamp(item.flags >> 8, 0, 500));
        }
        const int kind = rows.front().bookmark ? Favorites : SiteControls;
        const int choice = trackPopup(kind, std::move(rows));
        return choice > 0 ? choice - 10000 : choice;
    }
    catch (...)
    {
        return -1;
    }
}
