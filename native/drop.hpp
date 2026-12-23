#pragma once
// OLE delivers data only on a deliberate drop. No clipboard access, window
// hooks or profile discovery. The source must permit a copy or a link.
class LinkTarget final : public IDropTarget
{
    LONG refs{1};
    CLIPFORMAT format{};
    std::uint64_t owner{};

    static FORMATETC request(CLIPFORMAT type) noexcept
    {
        return {type, nullptr, DVASPECT_CONTENT, -1, TYMED_HGLOBAL};
    }
    static void highlight(bool on) noexcept
    {
        if (ui.linkOver != on)
        {
            ui.linkOver = on;
            damageTabs(47, 275);
        }
    }
    static std::uint64_t current() noexcept
    {
        return !ui.locked && !ui.page && !ui.appBar() && !ui.drag.id && ui.tabs.size() < 128 &&
                       ui.active >= 0 && ui.active < int(ui.tabs.size()) && IsWindowEnabled(ui.root)
                   ? ui.tabs[ui.active].id
                   : 0;
    }
    bool receive(IDataObject *object) const noexcept
    {
        auto spec = request(format);
        STGMEDIUM medium{};
        const auto id = owner;
        if (!object || FAILED(object->GetData(&spec, &medium)))
            return false;
        bool accepted = false;
        if (medium.tymed == TYMED_HGLOBAL && medium.hGlobal && id && id == current())
        {
            const auto bytes = GlobalSize(medium.hGlobal);
            if (bytes >= sizeof(wchar_t) && bytes <= 65536)
            {
                if (const auto *p = static_cast<const wchar_t *>(GlobalLock(medium.hGlobal)))
                {
                    const auto bound = bytes / sizeof(wchar_t);
                    const auto n = wcsnlen_s(p, bound);
                    if (n && n < bound && n <= 16384)
                        accepted = vh_drop_link(id, ui.privacy() ? 1 : 0, p, n) != 0;
                    GlobalUnlock(medium.hGlobal);
                }
            }
        }
        ReleaseStgMedium(&medium);
        return accepted;
    }

  public:
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void **out) noexcept override
    {
        if (!out)
            return E_POINTER;
        *out = nullptr;
        if (iid != __uuidof(IUnknown) && iid != __uuidof(IDropTarget))
            return E_NOINTERFACE;
        *out = static_cast<IDropTarget *>(this);
        AddRef();
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() noexcept override
    {
        return InterlockedIncrement(&refs);
    }
    ULONG STDMETHODCALLTYPE Release() noexcept override
    {
        const auto remaining = InterlockedDecrement(&refs);
        if (!remaining)
            delete this;
        return remaining;
    }
    HRESULT STDMETHODCALLTYPE DragEnter(IDataObject *data, DWORD keys, POINTL pt,
                                        DWORD *effect) noexcept override
    {
        format = 0;
        owner = current();
        if (data && owner)
        {
            for (auto type : {CLIPFORMAT(RegisterClipboardFormatW(L"UniformResourceLocatorW")),
                              CLIPFORMAT(CF_UNICODETEXT)})
            {
                auto spec = request(type);
                if (type && data->QueryGetData(&spec) == S_OK)
                {
                    format = type;
                    break;
                }
            }
        }
        return DragOver(keys, pt, effect);
    }
    HRESULT STDMETHODCALLTYPE DragOver(DWORD, POINTL pt, DWORD *effect) noexcept override
    {
        if (!effect)
            return E_POINTER;
        POINT p{pt.x, pt.y};
        const bool valid = format && owner && owner == current() && ScreenToClient(ui.panel, &p) &&
                           p.x >= 0 && p.x < ui.px(ui.w) && p.y >= 0 && (ui.home || p.y < ui.px(43));
        *effect = valid ? ((*effect & DROPEFFECT_COPY) ? DROPEFFECT_COPY : (*effect & DROPEFFECT_LINK))
                        : DROPEFFECT_NONE;
        highlight(*effect != DROPEFFECT_NONE);
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE DragLeave() noexcept override
    {
        owner = 0;
        format = 0;
        highlight(false);
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE Drop(IDataObject *data, DWORD keys, POINTL pt, DWORD *effect) noexcept override
    {
        auto result = DragOver(keys, pt, effect);
        if (SUCCEEDED(result) && *effect && !receive(data))
            *effect = DROPEFFECT_NONE;
        DragLeave();
        return result;
    }
};

bool linksRegistered{};
void registerLinks(HWND panel) noexcept
{
    if (FAILED(OleInitialize(nullptr)))
        return;
    if (auto *target = new (std::nothrow) LinkTarget)
    {
        linksRegistered = SUCCEEDED(RegisterDragDrop(panel, target));
        target->Release();
    }
    if (!linksRegistered)
        OleUninitialize();
}
void revokeLinks(HWND panel) noexcept
{
    if (linksRegistered)
    {
        linksRegistered = false;
        RevokeDragDrop(panel);
        OleUninitialize();
    }
}
