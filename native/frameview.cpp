// The public FrameView API is C++. Keep SDK types and ownership on this side of the boundary.
#define NOMINMAX
#include <windows.h>
#include <cmath>
#include <vector>
#include <FvSDK.h>

static DWORD foreground_game(const wchar_t* exe) {
    DWORD pid = 0;
    GetWindowThreadProcessId(GetForegroundWindow(), &pid);
    HANDLE process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    if (!process) return 0;
    wchar_t path[32768];
    DWORD size = _countof(path);
    const bool match = QueryFullProcessImageNameW(process, 0, path, &size)
        && CompareStringOrdinal(path, -1, exe, -1, TRUE) == CSTR_EQUAL;
    CloseHandle(process);
    return match ? pid : 0;
}

template<class T>
static FvStatus latest(FvSession session, FvMetricType type, DWORD pid, T& out) {
    Samples s;
    s.type = type;
    auto r = FvSDK_ReadData(session, &s, 1);
    if (r == FV_NO_DATA || (r == FV_SUCCESS && !s.mNumSamples)) return FV_SUCCESS;
    if (r != FV_MORE_DATA && r != FV_INSUFFICIENT_BUFFER && r != FV_SUCCESS) return r;
    if (!s.mNumSamples || s.mNumSamples > 65536) return FV_ERROR;
    std::vector<T> buffer(s.mNumSamples);
    s.mData = buffer.data();
    r = FvSDK_ReadData(session, &s, 1);
    if (r == FV_NO_DATA) return FV_SUCCESS;
    if (r != FV_SUCCESS) return r;
    if (s.mNumSamples > buffer.size()) return FV_ERROR;
    for (size_t i = 0; i < s.mNumSamples; ++i) {
        const auto& a = buffer[i];
        if (pid && a.mFPS.PID == pid && a.mTimestamp >= out.mTimestamp
            && std::isfinite(a.mFPS.AvgFPS) && a.mFPS.AvgFPS > 0) out = a;
    }
    return FV_SUCCESS;
}

using Tick = int (*)(void*, double, double);

static FvStatus collect(FvSession session, const wchar_t* exe, void* context, Tick tick) {
    FvMetricType types[] = {eAvgFPS, eAvgSWPCLatency};
    auto r = FvSDK_EnableMetrics(session, types, 2);
    if (r != FV_SUCCESS) return r;
    r = FvSDK_StartSession(session);
    if (r != FV_SUCCESS && r != FV_SDK_SESSION_IN_PROGRESS) return r;

    DWORD previous = foreground_game(exe);
    unsigned long long fpsTime = 0, pclTime = 0;
    for (unsigned step = 0;; ++step) {
        Sleep(1000);
        const DWORD pid = foreground_game(exe);
        r = FvSDK_SampleData(session, FVSDK_SAMPLEDATA_DONOTWAIT);
        // A newly started service can still be warming up after CreateSession.
        if (r == FV_SERVICE_ERROR && step < 3) r = FV_NO_DATA;
        if (r != FV_SUCCESS && r != FV_NO_DATA) return r;
        AvgFPS fps;
        AvgSWPCLatency pcl;
        if (r == FV_SUCCESS) {
            r = latest(session, eAvgFPS, pid, fps);
            if (r != FV_SUCCESS) return r;
            r = latest(session, eAvgSWPCLatency, pid, pcl);
            if (r != FV_SUCCESS) return r;
        }
        // Ignore the interval that straddles an Alt-Tab and repeated SDK samples.
        const bool active = pid && pid == previous;
        const bool fresh = active && fps.mTimestamp > fpsTime;
        const bool paired = fresh && pcl.mTimestamp > pclTime && fps.mFPS.SwapChain == pcl.mFPS.SwapChain;
        if (fps.mTimestamp) fpsTime = fps.mTimestamp;
        if (pcl.mTimestamp) pclTime = pcl.mTimestamp;
        previous = pid;
        if (!tick(context, fresh ? fps.mFPS.AvgFPS : 0, paired ? pcl.mFPS.AvgFPS : 0)) return FV_SUCCESS;
    }
}

extern "C" unsigned int r2oc_capture(const wchar_t* exe, void* context, Tick tick) {
    auto r = FvSDK_Initialize();
    if (r != FV_SUCCESS) return r;
    FvSession session = nullptr;
    r = FvSDK_CreateSession(&session);
    if (r == FV_SUCCESS) {
        try {
            r = collect(session, exe, context, tick);
        } catch (...) {
            r = FV_ERROR;
        }
        FvSDK_StopSession(session);
        FvSDK_DestroySession(session);
    }
    FvSDK_Shutdown();
    return r;
}
