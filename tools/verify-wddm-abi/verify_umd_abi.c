/*
 * Automated WDDM D3D11 UMD ABI Verification against Microsoft WDK 10.0.26100 headers.
 */
#define _AMD64_ 1
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
typedef LONG NTSTATUS;
#include <stdio.h>
#include <stddef.h>
#include <d3d9types.h>
#include <d3dumddi.h>
#include <d3d10umddi.h>

static int g_failures = 0;

#define CHECK_SIZE(T, EXPECTED) do { \
    if (sizeof(T) != (EXPECTED)) { \
        fprintf(stderr, "FAIL sizeof(%s): WDK=%zu, Rust=%zu\n", #T, sizeof(T), (size_t)(EXPECTED)); \
        g_failures++; \
    } \
} while (0)

#define CHECK_OFF(T, F, EXPECTED) do { \
    if (offsetof(T, F) != (EXPECTED)) { \
        fprintf(stderr, "FAIL offsetof(%s, %s): WDK=%zu, Rust=%zu\n", #T, #F, offsetof(T, F), (size_t)(EXPECTED)); \
        g_failures++; \
    } \
} while (0)

int main(void) {
    CHECK_SIZE(D3D10DDIARG_OPENADAPTER, 40);
    CHECK_OFF(D3D10DDIARG_OPENADAPTER, pAdapterCallbacks, 24);
    CHECK_OFF(D3D10DDIARG_OPENADAPTER, pAdapterFuncs_2, 32);
    CHECK_SIZE(D3D10_2DDI_ADAPTERFUNCS, 40);
    CHECK_SIZE(D3D10_2DDIARG_GETCAPS, 32);
    CHECK_SIZE(D3D10DDIARG_CALCPRIVATEDEVICESIZE, 12);
    CHECK_SIZE(D3D10DDIARG_CREATEDEVICE, 88);
    CHECK_OFF(D3D10DDIARG_CREATEDEVICE, p11DeviceFuncs, 24);
    CHECK_OFF(D3D10DDIARG_CREATEDEVICE, hDrvDevice, 32);
    CHECK_OFF(D3D10DDIARG_CREATEDEVICE, Flags, 72);
    CHECK_SIZE(D3D11DDI_DEVICEFUNCS, 1200);
    CHECK_OFF(D3D11DDI_DEVICEFUNCS, pfnDrawIndexed, 48);
    CHECK_OFF(D3D11DDI_DEVICEFUNCS, pfnDraw, 56);
    CHECK_OFF(D3D11DDI_DEVICEFUNCS, pfnClearRenderTargetView, 352);
    CHECK_OFF(D3D11DDI_DEVICEFUNCS, pfnFlush, 384);
    CHECK_OFF(D3D11DDI_DEVICEFUNCS, pfnDestroyDevice, 792);
    CHECK_OFF(D3D11DDI_DEVICEFUNCS, pfnDispatch, 1136);
    CHECK_SIZE(D3DDDI_ADAPTERCALLBACKS, 24);
    CHECK_SIZE(D3DDDI_DEVICECALLBACKS, 520);
    CHECK_OFF(D3DDDI_DEVICECALLBACKS, pfnPresentCb, 40);
    CHECK_OFF(D3DDDI_DEVICECALLBACKS, pfnRenderCb, 48);
    CHECK_OFF(D3DDDI_DEVICECALLBACKS, pfnEscapeCb, 72);
    CHECK_SIZE(D3DDDICB_ESCAPE, 40);

    if (g_failures > 0) {
        fprintf(stderr, "WDDM UMD ABI verification FAILED (%d mismatches)\n", g_failures);
        return 1;
    }
    printf("PASS: All WDDM D3D11 UMD ABI checks matched Microsoft WDK 10.0.26100 headers!\n");
    return 0;
}
