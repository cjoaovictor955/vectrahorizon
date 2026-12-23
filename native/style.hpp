#pragma once
namespace custom
{
struct Style
{
    int theme = 0, accent = 0, width = 170, lines = 1, motion = 100, scale = 100, backdrop = 0, dim = 25,
        radius = 10, close = 0, icons = 1, clock = 0;
    std::wstring image;
    std::array<int, 4> tiles{0, 1, 2, 3};
};
Style current;
constexpr art::C base(int theme)
{
    constexpr art::C colors[]{art::bar, 0xff17181c, 0xff072332, 0xff211532, 0xff0c2724, 0xff2e1522};
    return colors[theme];
}
constexpr art::C highlight(int accent)
{
    constexpr art::C colors[]{art::blue, 0xff67e2dc, 0xffc5a9ff, 0xffffc873, 0xffffa9d4, 0xff8de7a4};
    return colors[accent];
}
unsigned duration(unsigned ms)
{
    return std::max(1u, ms * unsigned(current.motion) / 100u);
}
bool valid(const Style &s)
{
    auto order = s.tiles;
    std::sort(order.begin(), order.end());
    if (order != std::array<int, 4>{0, 1, 2, 3})
        return false;
    return s.theme >= 0 && s.theme <= 5 && s.accent >= 0 && s.accent <= 5 && s.width >= 110 &&
           s.width <= 240 && s.lines >= 0 && s.lines <= 3 && s.motion >= 0 && s.motion <= 200 &&
           s.scale >= 85 && s.scale <= 130 && s.backdrop >= 0 && s.backdrop <= 3 && s.dim >= 0 &&
           s.dim <= 90 && s.radius >= 0 && s.radius <= 14 && s.close >= 0 && s.close <= 2 &&
           (s.icons == 0 || s.icons == 1) && (s.clock == 0 || s.clock == 1) && s.image.size() < 1024 &&
           (s.backdrop != 3 || !s.image.empty());
}
constexpr UINT_PTR minute = 0x5651;
bool timer{};
void clockTimer(HWND panel, bool on)
{
    if (on == timer)
        return;
    if (on)
    {
        SYSTEMTIME t{};
        GetLocalTime(&t);
        timer = SetTimer(panel, minute, 60000 - 1000 * t.wSecond - t.wMilliseconds, nullptr) != 0;
    }
    else
    {
        KillTimer(panel, minute);
        timer = false;
    }
}
void updateImage(bool home);
bool background(const art::Horizon &area);
int moving{};
} // namespace custom
