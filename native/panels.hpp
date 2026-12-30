#pragma once
// The floating surface is a sibling of the toolbar and the WebView.
namespace panel_design
{
constexpr art::C panel = 0xff10182b, card = 0xff18243c, edge = 0xff324663;
constexpr art::C ice = 0xffabd4ff, lilac = 0xffd2c1ff, mint = 0xff8ce7cc;
constexpr float sheetRadius = 15;

// Negative actions belong to the flyout only, never to the Rust command table.
constexpr int newer = -1, older = -2;

// Inset only the paint. Keep the full target and the keyboard outline concentric.
void option(Canvas &c, float x, float y, float w, float h, bool focus, art::C fill, art::C border)
{
    constexpr float radius = 10;
    if (focus)
        c.box(x - 1, y - 1, w + 2, h + 2, radius + 2, art::bar, art::white);
    c.box(x + 1, y + 1, w - 2, h - 2, radius, fill, border);
}

// Render the final suffix separately. A long name must never hide it or
// make a double extension look like a shorter, harmless name.
std::wstring fileSuffix(const std::wstring &name)
{
    const auto dot = name.rfind(L'.');
    if (dot == std::wstring::npos)
        return L"Sem extensão";
    if (name.size() - dot > 10)
        return L"Ext. longa";
    auto text = name.substr(dot);
    for (size_t i = 1; i < text.size(); ++i)
    {
        auto &c = text[i];
        if (c >= L'a' && c <= L'z')
            c = static_cast<wchar_t>(c - L'a' + L'A');
        else if (!(c >= L'A' && c <= L'Z') && !(c >= L'0' && c <= L'9'))
            return L"Ext. atípica";
    }
    return text;
}

constexpr float cardHeight = 120, footer = 42;
float top(float height)
{
    return height < 580 ? 57.f : 82.f;
}
constexpr float listTop()
{
    return 84;
}
float downloadHeight(size_t count)
{
    if (!count)
        return 174.f;
    return listTop() + float(std::min<size_t>(count, 3)) * cardHeight + (count > 3 ? footer : 6.f);
}
int visible(float height, int count)
{
    const float room = height - listTop();
    // Reserve a scroll hint only if the complete list does not already fit.
    if (!count || room >= count * cardHeight)
        return count;
    return std::max(1, static_cast<int>((room - footer) / cardHeight));
}
} // namespace panel_design

void Shell::stopReveal()
{
    if (revealStart)
        KillTimer(sheet, sheetTimer);
    revealStart = 0;
}
void Shell::advanceReveal()
{
    const auto elapsed = GetTickCount64() - revealStart;
    if (!tabMotion.enabled || elapsed >= custom::duration(160) || !floating())
        stopReveal();
    const float t = revealStart ? 1.f - vh_ease(elapsed, custom::duration(160)) : 0.f;
    const int height = px(sheetHeight * (1.f - .56f * t));
    SetWindowPos(sheet, HWND_TOP, px(sheetLeft), px(sheetTop - 5 * t), px(sheetWidth), height,
                 SWP_NOACTIVATE | SWP_SHOWWINDOW);
}
bool Shell::placeSheet()
{
    if (!floating())
    {
        stopReveal();
        if (GetWindowLongPtr(sheet, GWL_STYLE) & WS_VISIBLE)
        {
            ShowWindow(sheet, SW_HIDE);
            const auto style = GetWindowLongPtr(sheet, GWL_EXSTYLE);
            if ((style & WS_EX_LAYERED) && !SetWindowLongPtr(sheet, GWL_EXSTYLE, style & ~WS_EX_LAYERED))
                return false;
        }
        return true;
    }
    // WebView2 presents its own composited surface over regular GDI siblings.
    // Redirect just the open flyout and release its backing store on close.
    const auto style = GetWindowLongPtr(sheet, GWL_EXSTYLE);
    if (!full() && !(style & WS_EX_LAYERED))
    {
        SetWindowLongPtr(sheet, GWL_EXSTYLE, style | WS_EX_LAYERED);
        if (!SetLayeredWindowAttributes(sheet, 0, 255, LWA_ALPHA))
        {
            SetWindowLongPtr(sheet, GWL_EXSTYLE, style);
            return false;
        }
    }
    const float previousWidth = sheetWidth, previousHeight = sheetHeight;
    sheetWidth = std::min(w - 16, page == 1                ? (rows.empty() ? 372.f : 500.f)
                                  : page == 2              ? 460.f
                                  : page == 4 || page == 6 ? 500.f
                                                           : 462.f);
    const float requested = page == 1    ? panel_design::downloadHeight(rows.size())
                            : page == 2  ? 319.f
                            : page == 4  ? 380.f
                            : page == 6  ? (showUpdateCheck() ? 416.f : 372.f)
                            : dnsWindows ? 375.f
                                         : 354.f;
    sheetHeight = std::min(requested, h - (home ? 55.f : barHeight() + 11));
    if (previousWidth != sheetWidth || previousHeight != sheetHeight || sheetScale != scale)
    {
        sheetScale = scale;
        const int diameter = px(2 * panel_design::sheetRadius);
        if (auto region = CreateRoundRectRgn(0, 0, px(sheetWidth) + 1, px(sheetHeight) + 1, diameter, diameter))
            // A smaller region exposes siblings before SetWindowPos sees the old bounds.
            if (!SetWindowRgn(sheet, region, TRUE))
                DeleteObject(region);
    }
    sheetLeft = w - sheetWidth - 8;
    sheetTop = std::min((home ? 43.f : barHeight()) + 5, h - sheetHeight - 6);
    if (reveal && tabMotion.enabled && GetForegroundWindow() == root && IsWindowVisible(root) &&
        SetTimer(sheet, sheetTimer, 15, nullptr))
        revealStart = GetTickCount64();
    reveal = false;
    advanceReveal();
    InvalidateRect(sheet, nullptr, FALSE);
    return true;
}
void Shell::drawSheet(Canvas &c)
{
    // Download rows are newest first. Inserting or removing a file must
    // never redirect a keyboard confirmation to a different transfer.
    if (page == 1 && keyFocus >= Primary)
    {
        const int base = keyFocus >= Secondary ? Secondary : Primary;
        const auto id = target(keyFocus);
        const int start = std::clamp(scroll, 0, maxScroll());
        const int end = start + panel_design::visible(sheetHeight, int(rows.size()));
        keyFocus = 0;
        for (int i = start; i < end; ++i)
            if (rows[i].id == id && !(base == Primary ? rows[i].primary : rows[i].secondary).empty())
            {
                keyFocus = base + i;
                break;
            }
    }
    sheetHits.clear();
    c.box(.5f, .5f, sheetWidth - 1, sheetHeight - 1, panel_design::sheetRadius, panel_design::panel, 0xff52698b);
    panels(c);
    // A state change may remove a control, e.g. the last scroll button.
    if (keyFocus && std::none_of(sheetHits.begin(), sheetHits.end(),
                                 [&](const Hit &hit) { return hit.action == keyFocus; }))
        keyFocus = 0;
}
int Shell::maxScroll() const
{
    const int count = int(rows.size());
    return count - panel_design::visible(sheetHeight, count);
}
void Shell::step(int delta)
{
    if (page != 1 || locked)
        return;
    const int next = std::clamp(scroll + delta, 0, maxScroll());
    if (next == scroll)
        return;
    scroll = next;
    hover = 0;
    InvalidateRect(sheet, nullptr, FALSE);
}
void Shell::cycle(bool previous)
{
    if (home && !page && !locked)
    {
        const int last = keyFocus;
        keyFocus = startFocus(last, previous);
        invalidate(last);
        if (keyFocus == Address)
            SetFocus(edit);
        else
            SetFocus(panel);
        invalidate(keyFocus);
        return;
    }
    auto &items = floating() ? sheetHits : hits;
    auto first = items.end(), last = items.end(), picked = items.end();
    for (auto i = items.begin(); i != items.end(); ++i)
    {
        const int a = i->action;
        // The flyout contains only enabled controls. On the main panel skip
        // toolbar actions while navigating the lock or private save screen.
        if (!floating() && (i->y < 43 || (a != Unlock && a != Cancel && a != Destination &&
                                          (a < ConfirmFile || a > ToDesktop))))
            continue;
        if (first == items.end())
            first = i;
        if (i->action == keyFocus)
        {
            if (previous)
                picked = last;
        }
        else if (!previous && last != items.end() && last->action == keyFocus)
            picked = i;
        last = i;
    }
    if (picked == items.end())
        picked = previous ? last : first;
    invalidate(keyFocus);
    keyFocus = picked == items.end() ? 0 : picked->action;
    if (keyFocus == Destination && destination)
        SetFocus(destination);
    invalidate(keyFocus);
}
void Shell::activate(int action)
{
    if (action == panel_design::newer || action == panel_design::older)
    {
        const int distance = panel_design::visible(sheetHeight, int(rows.size()));
        step(action == panel_design::newer ? -distance : distance);
    }
    else if (action >= Primary)
    {
        auto id = target(action);
        if (id && !locked && page == 1)
            vh_download_action(id, action < Secondary);
    }
    else if (action == ToggleMotion && page == 6 && motionAllowed())
    {
        toggleMotion();
        InvalidateRect(sheet, nullptr, FALSE);
    }
    else if (action == HomeTabs && home && !page && !locked && !privacy() && !reader())
        vh_action(ListTabs);
    else if (action == Destination && destination)
        SetFocus(destination);
    else if (action)
        vh_action(action);
}
void Shell::chip(Canvas &c, float bx, float by, float bw, const wchar_t *text, int action, bool accent,
                 std::uint64_t id)
{
    if (!text || !*text)
        return;
    const bool inside = floating() && action != Alternate && action != Reload && action != ExpandSite;
    const bool hot = hover == action;
    const bool focus = keyFocus == action && GetFocus() == (inside ? sheet : panel);
    const bool privateOption = action >= PrivateStrict && action <= PrivateCompatible;
    const bool selected = accent && (privateOption || (action >= Economy && action <= Fast) ||
                                     action == DnsApp || action == DnsWindows);
    const bool toggle = action == RestoreTabs || action == ToggleMotion;
    const auto highlight = privateOption || action == Private ? panel_design::lilac : panel_design::ice;
    const auto fill = accent && !toggle ? (hot ? 0xffe0ecff : highlight) : hot ? 0xff32496a : 0xff1d2b45;
    const auto ink = accent && !toggle ? 0xff0d1932 : art::white;
    panel_design::option(c, bx, by, bw, 32, focus, fill, accent && !toggle ? 0 : (hot ? 0xff94b6f0 : 0xff415777));
    if (toggle)
    {
        const float track = bx + bw - 42;
        c.box(track, by + 8, 30, 16, 8, accent ? panel_design::mint : 0xff657592);
        c.dot(track + (accent ? 22 : 8), by + 16, 5.5f, accent ? 0xff11323a : art::white);
    }
    if (selected)
    {
        c.line(bx + 10, by + 16, bx + 13, by + 19, ink, 1.8f);
        c.line(bx + 13, by + 19, bx + 19, by + 12, ink, 1.8f);
    }
    const float inset = selected ? 18.f : 0.f;
    c.label(text, bx + (toggle ? 10 : 2 + inset), by - 1, bw - (toggle ? 56 : 4 + inset), 32, 13, ink,
            false, !toggle, accent && !toggle ? L"Segoe UI Semibold" : L"Segoe UI");
    (inside ? sheetHits : hits).push_back({bx, by, bw, 32, action, id});
}
void Shell::dnsPanel(Canvas &c)
{
    using namespace art;
    const float area = sheetWidth - 36, left = 18, right = left + area;
    const float top = 12;
    constexpr float tabsY = 55, note = 91, list = 136;
    // Keep the warning and the confirmation below the last provider even
    // at minimum height with a full web toolbar.
    const float stride = std::clamp((sheetHeight - list - (dnsWindows ? 79 : 58)) / 4, 34.f, 40.f);
    const float row = stride - 5;
    constexpr C mint = 0xff88e7d0, amber = 0xffffcf90;
    c.globe(left + 10, top + 19, blue);
    c.label(L"Escolher DNS", left + 30, top, area - 112, 38, 21, white, true, false);
    chip(c, right - 72, top + 3, 72, L"Fechar", Cancel);
    const float scopeWidth = (area - 122) / 2;
    chip(c, left, tabsY, scopeWidth, L"VectraHorizon", DnsApp, !dnsWindows);
    if (!privacy())
        chip(c, left + scopeWidth + 8, tabsY, scopeWidth, L"Windows", DnsWindows, dnsWindows);
    if (dnsWindows && dnsConfirmation < 0)
        chip(c, right - 106, tabsY, 106, L"Atualizar", DnsRefresh);
    c.label(dnsStatus.c_str(), left, note, area, 22, 14, dnsWindows || dnsWaiting ? amber : mint, true,
            false);
    c.label(dnsDetails.c_str(), left, note + 21, area, 22, 13, 0xffc5cfe3, false, false);
    const std::array<const wchar_t *, 4> names{dnsWindows ? L"Automático (DHCP)" : L"Usar DNS do Windows",
                                               L"Google", L"Cloudflare", L"Cloudflare Security"};
    const std::array<const wchar_t *, 4> ips{dnsWindows ? L"Remover DNS manual" : L"Padrão da conexão",
                                             L"8.8.8.8   ·   8.8.4.4", L"1.1.1.1   ·   1.0.0.1",
                                             L"1.1.1.2   ·   1.0.0.2"};
    if (dnsWindows && dnsConfirmation >= 0 && dnsConfirmation < 4)
    {
        const auto i = static_cast<std::size_t>(dnsConfirmation);
        c.box(left, list, area, 156, 14, 0xff2b2431, 0xff664a53);
        c.label(L"Alterar o DNS IPv4 do Windows?", left + 16, list + 9, area - 32, 29, 17, amber, true,
                false);
        c.label(names[i], left + 16, list + 41, area - 32, 24, 15, white, true, false);
        c.label(ips[i], left + 16, list + 65, area - 32, 25, 14, white, false, false);
        c.label(L"Afeta outros aplicativos e fica salvo até outra alteração.", left + 16, list + 98,
                area - 32, 22, 13, 0xffffe4cc, false, false);
        c.label(L"O DNS manual anterior não será restaurado sozinho.", left + 16, list + 121, area - 32, 22,
                13, 0xffffe4cc, false, false);
        // A second click on a provider must not hit the confirmation button.
        const float actions = std::clamp(sheetHeight - 44, list + 186, list + 193);
        c.label(L"O Windows pode pedir permissão de administrador.", left, list + 162, area, 23, 13, muted,
                false, false);
        chip(c, left, actions, 112, L"Cancelar", DnsCancel);
        chip(c, right - 199, actions, 199, L"Aplicar no Windows", DnsConfirm, true);
        return;
    }
    for (int i = 0; i < 4; ++i)
    {
        const float y0 = list + float(i) * stride, center = y0 + row / 2;
        const auto idx = static_cast<std::size_t>(i);
        const int action = DnsDefault + i;
        const bool selected = dnsSelected == i;
        const bool hot = dnsEnabled && hover == action;
        const bool focus = keyFocus == action && GetFocus() == sheet;
        const C color = selected ? mint : 0xff93accc;
        const C fill = hot ? 0xff273c60 : selected ? 0xff14303a : panel_design::card;
        panel_design::option(c, left, y0, area, row, focus, fill, selected ? 0xff52ad99 : panel_design::edge);
        c.dot(left + 24, center, 8.f, color);
        c.dot(left + 24, center, 6.3f, fill);
        if (selected)
            c.dot(left + 24, center, 4, mint);
        const float divider = right - 166;
        c.label(names[idx], left + 45, y0, divider - left - 51, row, 14,
                !dnsEnabled ? muted
                : selected  ? mint
                            : white,
                selected, false);
        c.label(ips[idx], divider, y0, right - divider - 16, row, 13,
                dnsEnabled ? 0xffc3d5f3 : muted, false, false, L"Segoe UI", true);
        if (dnsEnabled)
            sheetHits.push_back({left, y0, area, row, action});
    }
    const float info = std::min(list + 4 * stride + 2, sheetHeight - (dnsWindows ? 71 : 49));
    c.label(L"Cloudflare Security filtra domínios de malware e phishing.", left, info, area, 22, 13, 0xffd2dbed, false,
            false);
    c.label(dnsWindows         ? L"IPv4 da conexão ativa. Pode afetar todos os aplicativos."
            : dnsSelected == 0 ? L"O navegador segue o DNS configurado no Windows."
                               : L"DNS via HTTPS nesta sessão, inclusive em abas privadas.",
            left, info + 22, area, 22, 13, muted, false, false);
    if (dnsWindows)
        c.label(L"Automático remove o DNS manual. IPv6 é preservado.", left, info + 44, area, 22, 13, muted,
                false, false);
}
void Shell::panels(Canvas &c)
{
    using namespace art;
    const float outer = floating() ? sheetWidth : w;
    const float area = floating() ? outer - 36 : std::min(838.f, w - 48);
    const float left = (outer - area) / 2, right = left + area,
                top = floating() ? 12.f : panel_design::top(h);
    const bool compact = area < 660;
    const auto accent = privacy() ? 0xffd0b6ff : blue;
    if (page == 6)
    {
        // Keep both appearance actions in the header, even in the short layout.
        const bool customize = !privacy() && !site[0];
        const float titleSpace = area - (customize ? 284.f : 184.f);
        const float inset = titleSpace >= 180 ? 28.f : 0.f;
        if (inset > 0)
        {
            for (int i = 0; i < 3; ++i)
            {
                const float center = 22.f + 6 * i, knob = left + (i == 1 ? 14 : 6);
                c.line(left + 2, center, left + 18, center, panel_design::ice, 1.5f);
                c.dot(knob, center, 2.7f, panel_design::ice);
                c.dot(knob, center, 1.2f, panel_design::panel);
            }
        }
        c.label(L"Configurações", left + inset, 8, titleSpace - inset, 40, titleSpace < 152 ? 16.f : 20.f,
                white, true, false);
        if (customize)
            chip(c, right - 278, 12, 94, L"Personalizar", Customize);
        chip(c, right - 178, 12, 111, L"Visual dos sites", SiteAppearance);
        chip(c, right - 61, 12, 61, L"Fechar", Cancel);
        // A window created on a higher-DPI monitor can start below its logical minimum.
        const bool shortPanel = sheetHeight < (showUpdateCheck() ? 364.f : 326.f);
        const bool dense = sheetHeight < (showUpdateCheck() ? 410.f : 366.f);
        const float x0 = left + (shortPanel ? 105.f : 13.f), inner = area - 26;
        const float part = (right - x0 - (shortPanel ? 12.f : 25.f)) / 3;
        const float step = shortPanel ? std::clamp((sheetHeight - 58) / (showUpdateCheck() ? 5 : 4), 39.f, 55.f)
                                      : dense ? 38.f : 44.f;
        const float modeTop = shortPanel ? 12 + step : dense ? 84.f : 88.f;
        const float privateTop = dense ? 152.f : 162.f;
        const float levelTop = shortPanel ? modeTop + step : privateTop + (dense ? 38.f : 44.f);
        if (shortPanel)
            c.label(L"VectraFlux", left, modeTop, 99, 32, 14, white, true, false);
        else
        {
            c.box(left, 52, area, dense ? 94.f : 102.f, 14, panel_design::card, panel_design::edge);
            c.gauge(x0 + 10, modeTop - 16, mode);
            c.label(L"VectraFlux 3.0", x0 + 29, modeTop - 30, inner - 150, 28, 16, white, true, false);
            c.label(L"Nesta sessão", right - 128, modeTop - 29, 115, 26, 13, 0xffc1d4fa, false, false,
                    L"Segoe UI", true);
            c.label(mode == 0   ? L"Suspende ou libera abas inativas para poupar memória."
                    : mode == 1 ? L"Prioriza as abas que você usa com mais frequência."
                                : L"Mantém mais páginas prontas para retomar a navegação.",
                    x0, modeTop + 35, inner, 22, 13, 0xffc8d6f1, false, false);
            c.box(left, privateTop, area, dense ? 94.f : 110.f, 14, 0xff221f39, 0xff4d446a);
            c.lock(x0 + 10, levelTop - 21, .82f, panel_design::lilac);
            c.label(privacy() ? L"Esta aba privada" : L"Novas abas privadas", x0 + 29, levelTop - 35,
                    inner - 143, 28, 16, white, true, false);
            c.label(privateLevel == 0   ? L"Bloqueia recursos de terceiros, inclusive imagens."
                    : privateLevel == 1 ? L"Imagens externas via HTTPS podem revelar seu IP."
                                        : L"Permite recursos externos e a referência da página.",
                    x0, levelTop + (dense ? 32 : 35), inner, 22, 13, 0xffe2d8f8, false, false);
        }
        for (int i = 0; i < 3; ++i)
            chip(c, x0 + i * (part + 6), modeTop, part, modes[i], Economy + i, mode == i);
        chip(c, shortPanel ? left : right - 117, shortPanel ? levelTop : levelTop - (dense ? 36 : 37),
             shortPanel ? 99.f : 104.f,
             L"Privacidade", PrivacyInfo);
        constexpr std::array levels{L"Estrito", L"Equilibrado", L"Compatível"};
        for (int i = 0; i < 3; ++i)
            chip(c, x0 + i * (part + 6), levelTop, part, levels[i], PrivateStrict + i, privateLevel == i);
        const float options = shortPanel ? levelTop + step : dense ? 252.f : 282.f;
        const float half = (area - 8) / 2;
        chip(c, left, options, half, restoreTabs ? L"Restaurar abas · Sim" : L"Restaurar abas · Não",
             RestoreTabs, restoreTabs);
        if (motionAllowed())
            chip(c, right - half, options, half,
                 tabMotion.enabled ? L"Animações · Sim" : L"Animações · Não", ToggleMotion, tabMotion.enabled);
        else
            c.label(L"Windows desativou as animações", right - half, options, half, 32, 13, muted);
        const bool security = !privacy() && !site[0];
        const float shortcutWidth = area - (security ? 18.f : 12.f);
        const float dnsWidth = shortcutWidth * .15f, filters = shortcutWidth * (security ? .22f : .42f);
        const float securityWidth = security ? shortcutWidth * .35f : 0.f;
        chip(c, left, options + step, dnsWidth, torStatus() ? L"Tor" : vpn() ? L"VPN" : L"DNS", Dns);
        chip(c, left + dnsWidth + 6, options + step, filters, security ? L"AdBlock" : L"AdBlock e filtros", Protection);
        chip(c, left + dnsWidth + filters + 12, options + step, shortcutWidth - dnsWidth - filters - securityWidth,
             L"Downloads", Downloads);
        if (security)
            chip(c, right - securityWidth, options + step, securityWidth, L"VectraSecurity", VectraSecurity);
        if (showUpdateCheck())
        {
            const float checkTop = options + 2 * step;
            c.label(updateStatus[0] ? updateStatus : L"VectraHorizon " VH_LABEL, left, checkTop, area - 182, 32,
                    13, muted, false, false);
            chip(c, right - 174, checkTop, 174, checkingUpdate ? L"Procurando…" : L"Procurar atualização",
                 CheckUpdate, !checkingUpdate);
        }
        return;
    }
    if (page == 5)
    {
        dnsPanel(c);
        return;
    }
    if (page == 4)
    {
        c.lock(left + 10, top + 19, 1, panel_design::lilac);
        c.label(L"Privacidade e dados", left + 30, top, area - 116, 38, 21, white, true, false);
        chip(c, right - 72, top + 3, 72, L"Fechar", Cancel);
        const float base = top + 42;
        c.box(left, base, area, 120, 14, 0xff231e36, 0xff413654);
        c.label(!privacy()     ? L"Aba privada"
                : compatible() ? L"Privada · Compatível"
                : balanced()   ? L"Privada · Equilibrada"
                               : L"Privada · Estrita",
                left + 17, base + 8, area - 171, 34, 17, panel_design::lilac, true, false);
        chip(c, right - 144, base + 8, 130, L"Configurações", Settings);
        c.label(L"Cada aba privada isola cookies e dados de sites e exige HTTPS.", left + 17, base + 41,
                area - 34, 23, 13, 0xffe1d8f2, false, false);
        c.label(balanced()     ? L"Imagens externas podem revelar seu IP ao servidor da imagem."
                : compatible() ? L"Compatível permite sites externos e a referência da página."
                : privacy()    ? L"Estrita bloqueia recursos de terceiros, inclusive imagens."
                               : L"Ao fechar, a aba tenta apagar os dados. Downloads ficam no disco.",
                left + 17, base + 65, area - 34, 23, 13, 0xffded3ec, false, false);
        c.label(privacy() ? L"Vale só nesta aba. Recarregue para aplicar à página atual."
                          : L"No modo comum, o perfil pode manter cookies, cache e histórico.",
                left + 17, base + 88, area - 34, 23, 13, 0xffded3ec, false, false);
        const float end = base + (sheetHeight < 376 ? 126 : 130);
        c.box(left, end, area, 137, 14, panel_design::card, panel_design::edge);
        c.label(L"Conexões e registros", left + 17, end + 9, area - 34, 31, 17, panel_design::ice, true, false);
        c.label(torStatus() ? L"Esta aba usa apenas a rede Tor. Sites podem identificar você."
                : vpn()     ? L"O WARP recebe as conexões. Confira a saída em VPN."
                            : L"Sites veem seu IP. O Google recebe suas pesquisas.",
                left + 17, end + 37, area - 34, 23, 13, 0xffc5cee2, false, false);
        c.label(L"A rede e o Windows podem ter registros. Capturas são possíveis.", left + 17, end + 60,
                area - 34, 23, 13, 0xffc5cee2, false, false);
        c.label(reader() ? L"A leitura usa HTTPS, sem cookies e sem SmartScreen."
                         : L"Sites completos usam WebView2 com diagnóstico obrigatório.",
                left + 17, end + 83, area - 34, 23, 13, 0xffc5cee2, false, false);
        c.label(reader() ? L"F9 usa o perfil comum, com cookies e SmartScreen."
                         : L"O SmartScreen envia dados sobre sites e arquivos à Microsoft.",
                left + 17, end + 106, area - 34, 23, 13, 0xffc5cee2, false, false);
        const float actions = end + (sheetHeight < 376 ? 143 : 147);
        chip(c, left, actions, 179, L"Política da Microsoft", PrivacyStatement);
        chip(c, right - 160, actions, 160, L"Nova aba privada", Private, true);
        return;
    }
    if (page == 3)
    {
        c.label(L"Salvar arquivo privado", left, top, area - 106, 42, compact ? 23.f : 28.f, white, true,
                false);
        chip(c, right - 86, top + 5, 86, L"Voltar", Cancel);
        c.box(left, top + 55, area, 79, 13, 0xff302441, 0xff584574);
        c.lock(left + 27, top + 94, 1.04f, accent);
        c.label(L"O arquivo ficará no disco depois que a aba fechar.", left + 49, top + 65, area - 59, 28, 14,
                white, true, false);
        c.label(
            compact
                ? L"Pastas sincronizadas podem enviar uma cópia à nuvem."
                : L"Quem acessar a pasta poderá ver o arquivo. Pastas sincronizadas podem enviá-lo à nuvem.",
            left + 49, top + 94, area - 59, 25, 13, 0xffdbd0ed, false, false);
        c.label(L"Caminho completo do arquivo", left, top + 145, area, 28, 14, white, true, false);
        c.box(left, fileY(), area, 46, 10, field, GetFocus() == destination ? 0xffb194e4 : 0xff485576);
        hits.push_back({left, fileY(), area, 46, Destination});
        chip(c, left, fileY() + 62, 110, L"Downloads", ToDownloads);
        chip(c, left + 120, fileY() + 62, 120, L"Documentos", ToDocuments);
        chip(c, left + 250, fileY() + 62, 149, L"Área de Trabalho", ToDesktop);
        c.label(L"O arquivo pode guardar informações sobre a origem do download.", left, fileY() + 101, area,
                24, 13, 0xffded3ec, false, false);
        c.label(L"Confirme em até 2 min a partir do pedido.", left, fileY() + 144, area - 160, 32, 13, muted,
                false, false);
        chip(c, right - 151, fileY() + 144, 151, L"Salvar arquivo", ConfirmFile, true);
        return;
    }
    if (page == 1)
        c.download(left + 11, top + 19, 1.f, accent);
    else
        c.shield(left + 10, top + 19, .96f, paused ? 0xffffc68f : panel_design::mint);
    const bool history = page == 1 && std::any_of(rows.begin(), rows.end(), [](const Download &row) {
        return row.progress == 100 || row.primary.empty();
    });
    c.label(page == 1 ? L"Downloads" : L"AdBlock e filtros", left + 30, top,
            area - (history || page == 2 ? 236 : 116), 38, 21, white, true, false);
    if (history)
        chip(c, right - 199, top + 3, 119, L"Limpar a lista", ClearDownloads);
    if (page == 2)
        chip(c, right - 184, top + 3, 104, L"Privacidade", PrivacyInfo);
    chip(c, right - 72, top + 3, 72, L"Fechar", Cancel);
    if (page == 1)
    {
        if (rows.empty())
        {
            c.box(left, 58, area, 98, 12, panel_design::card, panel_design::edge);
            c.label(L"Nenhum download", left + 16, 70, area - 32, 30, 17, white, true, false);
            c.label(privacy() ? L"Arquivos salvos ficam no disco." : L"Atalho para abrir este painel",
                    left + 16, 106, area - (privacy() ? 32 : 110), 26, 13, muted, false, false);
            if (!privacy())
            {
                c.box(right - 87, 106, 71, 27, 7, 0xff233657, 0xff445d80);
                c.label(L"Ctrl + J", right - 87, 106, 71, 27, 13, panel_design::ice, true);
            }
            return;
        }
        if (privacy())
        {
            c.lock(left + 10, 64, .76f, accent);
            c.label(L"Pedidos expiram em 2 min. Arquivos salvos ficam no disco.",
                    left + 28, 48, area - 28, 32, 13, 0xffecdcff, true, false);
        }
        else
        {
            c.label(history ? L"Limpar remove só itens encerrados e preserva os arquivos."
                            : L"Confira o nome e a origem antes de salvar.",
                    left, 48, area, 32, 13, muted, false, false);
        }
        float y0 = panel_design::listTop();
        scroll = std::clamp(scroll, 0, maxScroll());
        const int end = scroll + panel_design::visible(sheetHeight, int(rows.size()));
        for (int i = scroll; i < end; ++i)
        {
            const auto &r = rows[i];
            float pos = y0 + (i - scroll) * panel_design::cardHeight;
            const bool saved = r.progress == 100 && !r.pending;
            const bool stopped = r.primary.empty();
            const auto tint = r.pending ? 0xffffcf90
                              : stopped ? 0xffffb5be
                              : saved   ? panel_design::mint
                                        : accent;
            c.box(left, pos, area, 113, 12, panel_design::card, panel_design::edge);
            c.box(left + 16, pos + 16, 38, 38, 11, 0xff263659);
            if (saved)
            {
                c.line(left + 28, pos + 35, left + 33, pos + 40, tint, 2.1f);
                c.line(left + 33, pos + 40, left + 42, pos + 30, tint, 2.1f);
            }
            else if (stopped)
            {
                c.line(left + 30, pos + 30, left + 40, pos + 40, tint, 2);
                c.line(left + 30, pos + 40, left + 40, pos + 30, tint, 2);
            }
            else
                c.download(left + 35, pos + 35, .95f, tint);
            bool warn = false;
            if (r.pending)
            {
                const auto suffix = panel_design::fileSuffix(r.name);
                warn = r.risky;
                c.box(right - 121, pos + 11, 104, 23, 7, warn ? 0xff472636 : 0xff243049);
                c.label(suffix.c_str(), right - 120, pos + 10, 102, 24, 12, warn ? 0xffffb5be : 0xffc1d6ff,
                        true);
            }
            c.label(r.name.c_str(), left + 66, pos + 10, area - (r.pending ? 198 : 85), 25, 15, white, true,
                    false);
            c.label(r.detail.c_str(), left + 66, pos + 36, area - 85, 22, 13,
                    r.pending || stopped ? tint : 0xffc3d0eb, false, false);
            const float track = area - 36;
            if (r.progress >= 0 && !saved)
            {
                c.box(left + 18, pos + 64, track, 4, 2, 0xff485d80);
                if (r.progress > 0)
                    c.box(left + 18, pos + 64, std::max(4.f, track * r.progress / 100.f), 4, 2, tint);
            }
            else
                c.line(left + 18, pos + 66, right - 18, pos + 66, panel_design::edge, 1);
            const wchar_t *tag = warn        ? L"Pode executar código"
                                 : r.pending ? L"Pendente"
                                 : saved     ? L"Salvo"
                                 : stopped   ? L"Interrompido"
                                             : L"Sem tamanho informado";
            std::wstring percent;
            if (!saved && !r.pending && r.progress >= 0)
            {
                percent = std::to_wstring(r.progress) + L"%";
                tag = percent.c_str();
            }
            c.label(tag, left + 16, pos + 74, area - 288, 32, 13, warn ? 0xffffb5be : tint, true, false);
            if (!r.secondary.empty())
                chip(c, right - (r.primary.empty() ? 113 : 266), pos + 74, 96, r.secondary.c_str(),
                     Secondary + i, false, r.id);
            if (!r.primary.empty())
                chip(c, right - 160, pos + 74, 143, r.primary.c_str(), Primary + i, r.pending, r.id);
        }
        if (maxScroll() > 0)
        {
            const float controls = sheetHeight - panel_design::footer;
            const auto info = std::to_wstring(scroll + 1) + L"–" + std::to_wstring(end) + L" de " +
                              std::to_wstring(rows.size()) + L"    ·    Role ou use ↑ e ↓";
            if (scroll > 0)
                chip(c, left, controls, 98, L"Mais novos", panel_design::newer);
            c.label(info.c_str(), left + 104, controls, area - 208, 32, 13, muted);
            if (scroll < maxScroll())
                chip(c, right - 98, controls, 98, L"Mais antigos", panel_design::older);
        }
        return;
    }
    const float ay = top + 43;
    const auto tint = paused ? 0xffffc68f : 0xff8fe8ca;
    c.box(left, ay, area, 66, 13, paused ? 0xff30241f : 0xff142830, paused ? 0xff51392d : 0xff26414b);
    const auto count = std::to_wstring(blocked);
    const float badge = 44 + std::max(0, int(count.size()) - 2) * 11.5f;
    c.box(left + 14, ay + 12, badge, 42, 11, paused ? 0xff483525 : 0xff1a4244);
    c.label(count.c_str(), left + 14, ay + 12, badge, 42, 19, tint, true);
    c.label(compatible() ? L"Privada compatível"
            : balanced() ? L"Proteção equilibrada"
            : privacy()  ? L"Proteção estrita"
            : paused     ? L"Listas pausadas nesta origem"
                         : L"Proteção ativa",
            left + badge + 28, ay + 6, area - badge - 40, 28, 17, tint, true, false);
    c.label(blocked == 1 ? L"Pedido bloqueado nesta página" : L"Pedidos bloqueados nesta página",
            left + badge + 28, ay + 33, area - badge - 40, 25, 13, white, false, false);
    float by = ay + 76;
    c.box(left, by, area, 169, 13, panel_design::card, panel_design::edge);
    c.label(L"Listas de filtros", left + 17, by + 11, area - 34, 30, 17, white, true, false);
    c.label(listStatus.c_str(), left + 17, by + 43, area - 34, 23, 14, accent, false, false);
    c.label(L"EasyList, EasyPrivacy, Brave, uBlock e outras.",
            left + 17, by + 69, area - 34, 23, 13, muted, false, false);
    if (privacy())
    {
        c.label(compatible() ? L"HTTPS com recursos externos e listas ativas."
                : balanced() ? L"Imagens externas HTTPS passam pelos filtros."
                             : L"HTTPS com restrição a recursos externos.",
                left + 17, by + 94, area - 34, 22, 13, 0xffd6c4ef, false, false);
        chip(c, left + 17, by + 124, 206, L"Configurar aba privada", Settings);
    }
    else
    {
        c.label(paused ? L"O bloqueio de rastreadores do Google continua ativo."
                       : L"Atualização automática a cada 8 a 72 horas.",
                left + 17, by + 92, area - 34, 22, 13, muted, false, false);
        chip(c, left + 17, by + 124, 130, L"Atualizar agora", UpdateLists, true);
        if (!home && !reader())
            chip(c, left + 155, by + 124, 194, paused ? L"Reativar e recarregar" : L"Pausar listas no site",
                 Toggle);
    }
}
