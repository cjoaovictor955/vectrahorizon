// Window commands share the tab strip. Tao still owns the resize frame,
// maximize work area, system menu, and close path (including downloads).
struct WindowRail
{
    static constexpr float cell = 42.f, row = 41.f, reserve = 3 * cell + 12;
    bool enabled{};
    int hot{}, down{};

    static int button(float x, float y, float width)
    {
        if (x < width - 3 * cell || x >= width || y < 0 || y >= row)
            return 0;
        return x < width - 2 * cell ? HTMINBUTTON : x < width - cell ? HTMAXBUTTON : HTCLOSE;
    }
    static bool command(WPARAM target)
    {
        return target == HTMINBUTTON || target == HTMAXBUTTON || target == HTCLOSE;
    }
    void paint(art::Canvas &c, HWND root, float width) const
    {
        if (!enabled || !c.visible(width - reserve, 0, reserve, row))
            return;
        c.line(width - reserve + 3, 13, width - reserve + 3, 29, 0xff364057, 1);
        const auto ink = [&](int part, float cx) {
            if (hot != part)
                return 0xffc4d0e4u;
            c.box(cx - cell / 2 + 4, 6, cell - 8, 30, 12,
                  part == HTCLOSE ? (down ? 0xff9f243d : 0xffcf314c)
                                  : (down ? 0xff435575 : 0xff2a3953));
            return 0xffffffffu;
        };
        const auto x = width - 2.5f * cell;
        c.line(x - 5, 21, x + 5, 21, ink(HTMINBUTTON, x), 1.2f);
        const float mid = x + cell;
        const auto color = ink(HTMAXBUTTON, mid);
        if (IsZoomed(root))
        {
            c.line(mid - 2, 18, mid - 2, 15, color, 1.1f);
            c.line(mid - 2, 15, mid + 5, 15, color, 1.1f);
            c.line(mid + 5, 15, mid + 5, 22, color, 1.1f);
            c.line(mid + 5, 22, mid + 2, 22, color, 1.1f);
            c.box(mid - 5, 18, 7, 7, 1, 0, color);
        }
        else
            c.box(mid - 4.5f, 16, 9, 9, 1, 0, color);
        const float end = mid + cell;
        const auto close = ink(HTCLOSE, end);
        c.line(end - 4.5f, 16, end + 4.5f, 25, close, 1.25f);
        c.line(end - 4.5f, 25, end + 4.5f, 16, close, 1.25f);
    }
    void set(HWND panel, float scale, float width, int hover, int pressed)
    {
        if (hot == hover && down == pressed)
            return;
        hot = hover;
        down = pressed;
        RECT r{LONG((width - reserve) * scale), 0, LONG(std::ceil(width * scale)), LONG(std::ceil(row * scale))};
        InvalidateRect(panel, &r, FALSE);
    }
    // Return true only for a message owned by a caption button. Hover still
    // reaches the default procedure for the Windows 11 Snap menu.
    bool handle(HWND root, HWND panel, float scale, float width, UINT msg, WPARAM wp, LPARAM lp)
    {
        switch (msg)
        {
        case WM_NCMOUSEMOVE:
            if (command(wp) && hot != int(wp))
            {
                TRACKMOUSEEVENT t{sizeof(t), TME_LEAVE | TME_NONCLIENT, root, 0};
                TrackMouseEvent(&t);
            }
            set(panel, scale, width, command(wp) ? int(wp) : 0, down);
            break;
        case WM_NCMOUSELEAVE:
            set(panel, scale, width, 0, down);
            break;
        case WM_NCLBUTTONDOWN:
        case WM_NCLBUTTONDBLCLK:
            if (command(wp))
            {
                SetCapture(root);
                if (GetCapture() == root)
                    set(panel, scale, width, int(wp), int(wp));
                return true;
            }
            break;
        case WM_MOUSEMOVE:
        case WM_LBUTTONUP:
            if (down && GetCapture() == root)
            {
                const int over = button(GET_X_LPARAM(lp) / scale, GET_Y_LPARAM(lp) / scale, width);
                const int pressed = down;
                if (msg == WM_MOUSEMOVE)
                    set(panel, scale, width, over == pressed ? pressed : 0, pressed);
                else
                {
                    set(panel, scale, width, 0, 0);
                    ReleaseCapture();
                    if (over == pressed)
                    {
                        const auto action = pressed == HTCLOSE       ? SC_CLOSE
                                            : pressed == HTMINBUTTON ? SC_MINIMIZE
                                            : IsZoomed(root)         ? SC_RESTORE
                                                                     : SC_MAXIMIZE;
                        PostMessage(root, WM_SYSCOMMAND, action, 0);
                    }
                }
                return true;
            }
            break;
        case WM_CANCELMODE:
        case WM_CAPTURECHANGED:
        case WM_SIZE:
            if (hot || down)
            {
                const bool release = down && GetCapture() == root && msg != WM_CAPTURECHANGED;
                set(panel, scale, width, 0, 0);
                if (release) ReleaseCapture();
            }
            break;
        }
        return false;
    }
};
