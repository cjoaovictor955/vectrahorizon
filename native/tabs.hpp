#pragma once
// Actions refer to stable tab IDs. The Rust event loop validates them again
// because the mouse capture or the native menu can outlive a navigation.
void Shell::project()
{
    const float oldDns = dnsLeft();
    const bool grouped = std::any_of(tabs.begin(), tabs.end(), [](const Tab &t) { return bool(t.group); });
    if (grouped || groups)
    {
        stopAccent();
        tabMotion.pending = false;
        resetTargets();
    }
    if (!grouped)
        groups.reset();
    else
    {
        if (!groups)
            groups = std::make_unique<Projection>();
        auto &p = *groups;
        p.length = 0;
        for (int first = 0; first < int(tabs.size());)
        {
            const auto &g = tabs[first].group;
            int end = first + 1;
            if (g)
            {
                while (end < int(tabs.size()) && tabs[end].group && tabs[end].group->id == g->id)
                    ++end;
                p.counts[first] = end - first;
                p.items[p.length++] = -first - 1;
            }
            for (int i = first; i < end; ++i)
            {
                if (g && g->collapsed)
                    p.positions[i] = p.length - 1;
                else
                {
                    p.positions[i] = p.length;
                    p.items[p.length++] = i;
                }
            }
            first = end;
        }
    }
    pinCount = 0;
    while (pinCount < int(tabs.size()) && (tabs[pinCount].flags & pinnedTab))
        ++pinCount;
    // Group headers, collapsed groups and pinned widths affect compact mode.
    toolsChanged |= oldDns != dnsLeft();
    orderDirty = false;
}

Strip Shell::stripLayout(int index) const
{
    const int count = slots(), selected = groups ? groups->positions[index] : index;
    const float room = std::max(112.f, dnsLeft() - 94);
    if (!pinCount)
    {
        auto layout = vh_strip_layout(room, count, selected);
        if (layout.shown && layout.shown == count)
            layout.width = std::min(float(custom::current.width), room / layout.shown);
        return {layout, 0};
    }

    // Use the same minimum and overflow reserve as vh_strip_layout. Start
    // with the selection and fit preceding slots first, including headers.
    Strip result{{std::clamp(selected, 0, count - 1), 1, 78}, pinCount};
    const float usable = room - (result.span(0, count) > room ? 50.f : 0.f);
    while (result.first && result.span(result.first - 1, result.shown + 1) <= usable)
    {
        --result.first;
        ++result.shown;
    }
    while (result.first + result.shown < count && result.span(result.first, result.shown + 1) <= usable)
        ++result.shown;
    const int fixed = std::clamp(pinCount - result.first, 0, result.shown);
    const int normal = result.shown - fixed;
    if (normal)
    {
        const float available = usable - fixed * Strip::pinnedWidth;
        result.width = std::min(available / normal, float(custom::current.width));
    }
    return result;
}

void Shell::drawGroup(Canvas &c, int i, float tx, float tw)
{
    const auto &g = *tabs[i].group;
    const auto ink = groupColors[g.color];
    const int count = groups->counts[i];
    const bool selected = g.collapsed && active >= i && active < i + count;
    const bool hot = hover == GroupHeader + i;
    hits.push_back({tx, 4, tw - 4, 35, GroupHeader + i});
    if (!c.visible(tx, 3, tw, 38))
        return;
    const auto fill = art::Horizon::mix(art::bar, ink, hot ? .25f : selected ? .2f : .12f);
    c.box(tx, 7, tw - 4, 28, 7, fill, selected ? ink : 0);
    if (selected)
    {
        const float mid = tx + (tw - 4) / 2;
        const float radius = std::min(43.f, (tw - 4) * .28f);
        c.line(mid - radius, 41, mid + radius, 41, ink, 2);
    }
    if (g.collapsed)
    {
        c.line(tx + 12, 17, tx + 16, 21, ink, 1.6f);
        c.line(tx + 16, 21, tx + 12, 25, ink, 1.6f);
    }
    else
    {
        c.line(tx + 10, 19, tx + 14, 23, ink, 1.6f);
        c.line(tx + 14, 23, tx + 18, 19, ink, 1.6f);
    }
    const bool number = tw >= 104;
    c.label(g.name.c_str(), tx + 23, 6, tw - (number ? 64.f : 34.f), 30, 13,
            hot || selected ? art::white : ink, false, false, L"Segoe UI Semibold");
    if (number)
    {
        wchar_t value[5]{};
        swprintf_s(value, L"%d", count);
        c.box(tx + tw - 39, 11, 29, 21, 6, 0x80071020);
        c.label(value, tx + tw - 39, 10, 29, 22, 11, ink, true);
    }
}

int stripIndex(int action)
{
    for (int base : {int(SelectTab), int(CloseTab), int(GroupHeader)})
        if (action >= base && action < base + int(ui.tabs.size()))
            return action - base;
    return -1;
}

void Shell::tabMenuAt(float a, float b)
{
    const int action = hit(a, b);
    const int i = stripIndex(action);
    if (i >= 0)
        vh_arrange(tabs[i].id, 0, action < SelectTab ? 10 : 0);
}

void Shell::beginDrag(int action, int a, int b)
{
    const int i = stripIndex(action);
    if (i < 0)
        return;
    stopLanding();
    const UINT dpi = GetDpiForWindow(panel);
    drag = {};
    drag.id = tabs[i].id;
    drag.x = a;
    drag.y = b;
    drag.thresholdX = std::max(3, GetSystemMetricsForDpi(SM_CXDRAG, dpi));
    drag.thresholdY = std::max(3, GetSystemMetricsForDpi(SM_CYDRAG, dpi));
    drag.block = action < SelectTab;
    drag.slot = groups ? groups->positions[i] : i;
    if (drag.block && groups && tabs[i].group && !tabs[i].group->collapsed)
    {
        --drag.slot;
        drag.count += groups->counts[i];
    }
    SetCapture(panel);
    if (GetCapture() != panel)
        drag = {};
}

// Keep the dirty rectangle inside the strip, including divider and shadow.
void damageTabs(float a, float b)
{
    RECT r{ui.px(std::min(a, b) - 4), 0, ui.px(std::max(a, b) + 4), ui.px(43)};
    InvalidateRect(ui.panel, &r, FALSE);
}

float Shell::dragShift(int slot, float distance) const
{
    if (slot >= drag.slot && slot < drag.slot + drag.count)
        return drag.dx;
    const float n = float(slot < drag.slot ? drag.slot - slot : slot - drag.slot - drag.count + 1);
    const float direction = slot < drag.slot ? -1.f : 1.f;
    const float fraction = std::clamp(direction * drag.slide - n + 1.f, 0.f, 1.f);
    return -direction * fraction * distance;
}

void Shell::stopLanding()
{
    if (!landing.id)
        return;
    KillTimer(panel, dragTimer);
    landing = {};
    recheckPointer = true;
    const auto layout = stripLayout();
    damageTabs(47, layout.end());
}

void Shell::advanceDrag(ULONGLONG now)
{
    const auto layout = stripLayout();
    if (landing.id)
    {
        const auto elapsed = now - landing.start;
        if (elapsed >= custom::duration(110) || !tabMotion.enabled || groups)
            return stopLanding();
        for (int k = 0; k < layout.shown; ++k)
            if (tabs[k + layout.first].id == landing.id)
            {
                const float target = layout.left(k + layout.first);
                const float old = landing.delta;
                landing.delta = (landing.left - target) * (1 - vh_ease(elapsed, custom::duration(110)));
                damageTabs(target + std::min(old, landing.delta),
                           target + std::max(old, landing.delta) + layout.span(k + layout.first));
                return;
            }
        return stopLanding();
    }
    if (!drag.moving)
        return;
    const float old = drag.slide;
    const float u = tabMotion.enabled ? vh_ease(now - drag.started, custom::duration(105)) : 1.f;
    drag.slide = std::lerp(drag.from, drag.to, u);
    const int first = drag.slot + int(std::floor(std::min(old, drag.slide)));
    const int end = drag.slot + drag.count + int(std::ceil(std::max(old, drag.slide)));
    damageTabs(layout.left(std::max(layout.first, first)),
               layout.left(std::min(layout.first + layout.shown, end)));
    if (u >= 1)
        KillTimer(panel, dragTimer);
}

void Shell::armPair()
{
    KillTimer(panel, pairTimer);
    if (!drag.moving || !drag.candidate || drag.candidate != drag.target)
        return;
    drag.pairing = true;
    const auto layout = stripLayout();
    const float left = layout.left(drag.slot) + drag.dx;
    damageTabs(left, left + layout.span(drag.slot));
}

void Shell::moveDrag(int a, int b)
{
    if (!drag.moving && std::abs(a - drag.x) < drag.thresholdX && std::abs(b - drag.y) < drag.thresholdY)
        return;
    const auto layout = stripLayout();
    const int first = layout.first, shown = layout.shown;
    if (drag.slot < first || drag.slot >= first + shown)
        return endDrag(false);
    if (!drag.moving)
    {
        stopAccent();
        drag.moving = true;
        changeHover(0);
    }
    const float mouse = float(a) / scale;
    const float left = layout.left(drag.slot);
    const float old = drag.dx;
    const float movingWidth = layout.span(drag.slot, std::min(drag.count, first + shown - drag.slot));
    const int boundary = std::clamp(pinCount, first, first + shown);
    const float minX = layout.left(drag.slot < boundary ? first : boundary);
    const float maxX = layout.left(drag.slot < boundary ? boundary : first + shown) - movingWidth;
    drag.dx = std::clamp(float(a - drag.x) / scale, minX - left, std::max(minX, maxX) - left);
    damageTabs(left + std::min(old, drag.dx), left + std::max(old, drag.dx) + movingWidth);
    drag.target = 0;
    int shift = 0;
    std::uint64_t candidate = 0;
    if (b >= 0 && b < px(52) && mouse >= 35 && mouse < dnsLeft())
    {
        const int start = drag.slot, end = start + drag.count;
        // Cross each neighbour halfway through its own width. A pinned icon
        // can be much narrower than the tab moving past it.
        const float edge = left + drag.dx + (drag.dx > 0 ? movingWidth : 0.f);
        int slot = drag.dx > 0 ? std::min(end, first + shown) - 1 : start;
        if (drag.dx > 0)
            while (slot + 1 < first + shown && edge >= layout.left(slot + 1) + layout.span(slot + 1) / 2)
                ++slot;
        if (drag.dx < 0)
            while (slot > first && edge <= layout.left(slot) - layout.span(slot - 1) / 2)
                --slot;
        const int item = groups ? groups->items[slot] : slot;
        const int i = item < 0 ? -item - 1 : item;
        const bool right = slot >= end;
        const bool own = slot >= start && slot < end;
        const bool beyond = mouse >= layout.end();
        int gap = right ? slot + 1 : slot;
        int op = right ? 3 : 2;
        if ((drag.block || item < 0 || beyond) && tabs[i].group)
        {
            int head = i;
            while (head > 0 && tabs[head - 1].group && tabs[head - 1].group->id == tabs[i].group->id)
                --head;
            int begin = groups->positions[head] - (tabs[head].group->collapsed ? 0 : 1);
            const int last = groups->positions[head + groups->counts[head] - 1] + 1;
            const bool join = !drag.block && item < 0 && mouse > layout.left(slot) + 12;
            gap = (beyond || join || (drag.block && right)) ? last : begin;
            op = beyond ? 9 : join ? 4 : 7;
        }
        if (drag.block)
            op = right ? 6 : 5;
        if (!own || (beyond && !drag.block && tabs[i].group))
        {
            drag.target = tabs[i].id;
            drag.op = op;
            shift = gap < start ? gap - start : gap > end ? gap - end : 0;
            const int source = groups ? groups->items[start] : start;
            if (!drag.block && source >= 0 && !tabs[source].group && !tabs[i].group &&
                !((tabs[source].flags ^ tabs[i].flags) & 4) &&
                !((tabs[source].flags | tabs[i].flags) & pinnedTab) &&
                std::abs(edge - layout.left(slot + int(right))) < layout.span(slot) * .23f && !beyond)
                candidate = drag.target;
        }
    }
    if (candidate != drag.candidate || (!drag.pairing && std::abs(a - drag.holdX) > px(6)))
    {
        KillTimer(panel, pairTimer);
        drag.pairing = false;
        drag.candidate = candidate;
        drag.holdX = a;
        if (candidate)
            SetTimer(panel, pairTimer, 470, nullptr);
    }
    if (drag.to != float(shift))
    {
        drag.from = drag.slide;
        drag.to = float(shift);
        drag.started = GetTickCount64();
        if (!tabMotion.enabled || !SetTimer(panel, dragTimer, 15, nullptr))
            advanceDrag(drag.started + 105);
    }
    SetCursor(LoadCursor(nullptr, b < 0 || b >= px(52) ? IDC_NO : IDC_HAND));
}

void Shell::endDrag(bool commit)
{
    if (!drag.id)
        return;
    const auto previous = drag;
    drag = {};
    KillTimer(panel, dragTimer);
    KillTimer(panel, pairTimer);
    if (GetCapture() == panel)
        ReleaseCapture();
    const auto layout = stripLayout();
    if (previous.moving)
    {
        recheckPointer = true;
        damageTabs(47, layout.end());
    }
    if (!commit || locked || page)
        return;
    if (!previous.moving)
        return vh_arrange(previous.id, 0, previous.block ? 1 : 8);
    if (!groups && !previous.pairing && tabMotion.enabled && SetTimer(panel, dragTimer, 15, nullptr))
        landing = {previous.id, layout.left(previous.slot) + previous.dx, previous.dx, GetTickCount64()};
    if (previous.target)
        vh_arrange(previous.id, previous.target, previous.pairing ? 11 : previous.op);
}

struct GroupEditor
{
    wchar_t *name;
    int *color;
    bool rename;
    int index, chosen{};
    bool custom{};
    float scale{};
    static constexpr art::C background = 0xff111b2f;
    void position(HWND window)
    {
        const auto px = [&](float v) { return int(std::lround(scale * v)); };
        float left = 47;
        for (const auto &hit : ui.hits)
            if (hit.action == SelectTab + index || hit.action == GroupHeader + index)
            {
                left = hit.x;
                break;
            }
        POINT point{ui.px(left), ui.px(45)};
        ClientToScreen(ui.panel, &point);
        MONITORINFO info{sizeof(info)};
        const int width = px(320), height = px(211);
        if (GetMonitorInfo(MonitorFromWindow(ui.root, MONITOR_DEFAULTTONEAREST), &info))
        {
            const RECT r = info.rcWork;
            point.x = std::max(r.left, std::min(r.right - width, point.x));
            point.y = std::max(r.top, std::min(r.bottom - height, point.y));
        }
        SetWindowPos(window, nullptr, point.x, point.y, width, height, SWP_NOZORDER | SWP_NOACTIVATE);
        HRGN mask = CreateRoundRectRgn(0, 0, width + 1, height + 1, px(30), px(30));
        if (mask && !SetWindowRgn(window, mask, TRUE))
            DeleteObject(mask);
        auto place = [&](int id, int x, int y, int w, int h) {
            SetWindowPos(GetDlgItem(window, id), nullptr, px(float(x)), px(float(y)), px(float(w)),
                         px(float(h)), SWP_NOZORDER | SWP_NOACTIVATE);
        };
        place(201, 30, 58, 260, 22);
        for (int j = 0; j < 6; ++j)
            place(210 + j, 18 + j * 49, 109, 38, 36);
        place(IDCANCEL, 18, 157, 119, 36);
        place(IDOK, 147, 157, 155, 36);
        SetDlgItemText(window, IDOK, rename ? L"Salvar" : L"Criar grupo");
        SendDlgItemMessage(window, 201, EM_SETCUEBANNER, TRUE, reinterpret_cast<LPARAM>(L"Nome do grupo"));
    }
    void paint(HWND window) const
    {
        art::PaintSession draw(window);
        if (!draw.dc)
            return;
        Canvas c(draw.dc, scale);
        c.g.Clear(background);
        const auto ink = groupColors[chosen];
        c.box(.5f, .5f, 319, 210, 15, background, 0xff394963);
        c.box(18, 16, 19, 15, 4, art::Horizon::mix(background, ink, .23f), ink);
        c.box(23, 21, 19, 15, 4, background, ink);
        c.line(28, 26, 37, 26, ink, 1.5f);
        c.label(rename ? L"Editar grupo" : L"Novo grupo", 52, 10, 240, 32, 17, art::white, true, false);
        c.box(18, 49, 284, 39, 10, art::field, GetFocus() == GetDlgItem(window, 201) ? ink : 0xff3f506b);
        c.label(L"Cor do grupo", 21, 91, 270, 19, 12, 0xffb4c5dd, false, false);
    }
    void button(const DRAWITEMSTRUCT &d) const
    {
        Canvas c(d.hDC, scale);
        c.g.Clear(background);
        const auto ink = groupColors[chosen];
        const bool focus = (d.itemState & ODS_FOCUS) != 0;
        const bool down = (d.itemState & ODS_SELECTED) != 0;
        if (d.CtlID >= 210 && d.CtlID < 216)
        {
            const int j = int(d.CtlID) - 210;
            const auto fill = groupColors[j];
            if (focus)
                c.box(1, 1, 36, 34, 9, 0xff2e4262, art::white);
            if (j == chosen)
            {
                c.dot(19, 18, 15, fill);
                c.dot(19, 18, 13, background);
            }
            c.dot(19, 18, down ? 9.f : 11.f, fill);
            if (j == chosen)
            {
                c.line(14.5f, 18, 18, 21.5f, background, 2);
                c.line(18, 21.5f, 24, 14.5f, background, 2);
            }
        }
        else
        {
            const bool ok = d.CtlID == IDOK;
            const float w = ok ? 155.f : 119.f;
            const art::C fill = ok ? ink : 0xff243451;
            c.box(1, 1, w - 2, 34, 10, down ? art::Horizon::mix(fill, background, .24f) : fill,
                  focus ? art::white : 0);
            c.label(ok ? (rename ? L"Salvar" : L"Criar grupo") : L"Cancelar", 0, 0, w, 35, 14,
                    ok ? background : art::white, true);
        }
    }
};

INT_PTR CALLBACK groupProc(HWND window, UINT message, WPARAM wp, LPARAM lp) noexcept
{
    constexpr int name = 201, color = 202;
    auto data = reinterpret_cast<GroupEditor *>(GetWindowLongPtr(window, DWLP_USER));
    if (message == WM_INITDIALOG)
    {
        data = reinterpret_cast<GroupEditor *>(lp);
        SetWindowLongPtr(window, DWLP_USER, lp);
        data->custom = GetDlgItem(window, 210) != nullptr;
        data->chosen = *data->color;
        data->scale = ui.scale;
        SetWindowText(window, data->rename ? L"Editar grupo" : L"Novo grupo");
        SendDlgItemMessage(window, name, EM_SETLIMITTEXT, 32, 0);
        SetDlgItemText(window, name, data->name);
        SendDlgItemMessage(window, name, EM_SETSEL, 0, -1);
        if (data->custom)
        {
            data->position(window);
            return TRUE;
        }
        for (auto item : {L"Azul", L"Violeta", L"Verde", L"Laranja", L"Rosa", L"Turquesa"})
            SendDlgItemMessage(window, color, CB_ADDSTRING, 0, reinterpret_cast<LPARAM>(item));
        SendDlgItemMessage(window, color, CB_SETCURSEL, *data->color, 0);
        RECT owner{}, box{};
        if (GetWindowRect(ui.root, &owner) && GetWindowRect(window, &box))
            SetWindowPos(window, nullptr, owner.left + (owner.right - owner.left - box.right + box.left) / 2,
                         owner.top + (owner.bottom - owner.top - box.bottom + box.top) / 2, 0, 0,
                         SWP_NOSIZE | SWP_NOZORDER);
        return TRUE;
    }
    if (!data)
        return FALSE;
    if (data->custom)
    {
        switch (message)
        {
        case WM_ACTIVATE:
            if (LOWORD(wp) == WA_INACTIVE && IsWindowVisible(window))
                return EndDialog(window, 0);
            break;
        case WM_PAINT:
            data->paint(window);
            return TRUE;
        case WM_ERASEBKGND:
            return TRUE;
        case WM_CTLCOLOREDIT:
            SetTextColor(reinterpret_cast<HDC>(wp), RGB(240, 245, 255));
            SetBkColor(reinterpret_cast<HDC>(wp), art::fieldBrush);
            return reinterpret_cast<INT_PTR>(ui.brush);
        case WM_DRAWITEM:
            data->button(*reinterpret_cast<DRAWITEMSTRUCT *>(lp));
            return TRUE;
        case WM_COMMAND:
            if (LOWORD(wp) == name && (HIWORD(wp) == EN_SETFOCUS || HIWORD(wp) == EN_KILLFOCUS))
                InvalidateRect(window, nullptr, FALSE);
            if (LOWORD(wp) >= 210 && LOWORD(wp) < 216 && HIWORD(wp) == BN_CLICKED)
            {
                data->chosen = int(LOWORD(wp)) - 210;
                RedrawWindow(window, nullptr, nullptr, RDW_INVALIDATE | RDW_ALLCHILDREN);
                return TRUE;
            }
            break;
        }
    }
    if (message != WM_COMMAND)
        return FALSE;
    if (LOWORD(wp) == IDCANCEL)
        return EndDialog(window, 0);
    if (LOWORD(wp) == IDOK)
    {
        GetDlgItemText(window, name, data->name, 33);
        if (std::wstring_view(data->name).find_first_not_of(L" \t") == std::wstring_view::npos)
        {
            SetFocus(GetDlgItem(window, name));
            return TRUE;
        }
        *data->color =
            data->custom ? data->chosen : int(SendDlgItemMessage(window, color, CB_GETCURSEL, 0, 0));
        return EndDialog(window, 1);
    }
    return FALSE;
}
