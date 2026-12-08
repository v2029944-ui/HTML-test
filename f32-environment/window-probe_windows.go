package main

import (
	"os"
	"runtime"
	"strconv"
	"syscall"
	"unsafe"
)

type windowClass struct {
	style                   uint32
	windowProc              uintptr
	classExtra, windowExtra int32
	instance, icon, cursor  uintptr
	background              uintptr
	menuName, className     *uint16
}

type message struct {
	window         uintptr
	id             uint32
	wParam, lParam uintptr
	time           uint32
	x, y           int32
	private        uint32
}

func main() {
	if len(os.Args) != 2 {
		os.Exit(41)
	}
	mark := func(stage string) {
		if err := os.WriteFile(os.Args[1], []byte(stage), 0600); err != nil {
			os.Exit(42)
		}
	}
	markError := func(stage string, err error) {
		if dllError, ok := err.(*syscall.DLLError); ok {
			err = dllError.Err
		}
		if code, ok := err.(syscall.Errno); ok {
			mark(stage + ":" + strconv.FormatUint(uint64(code), 10))
		} else {
			mark(stage)
		}
	}
	runtime.LockOSThread()
	mark("entered")

	kernel := syscall.NewLazyDLL("kernel32.dll")
	var directory [syscall.MAX_PATH]uint16
	length, _, _ := kernel.NewProc("GetSystemDirectoryW").Call(uintptr(unsafe.Pointer(&directory[0])), uintptr(len(directory)))
	if length == 0 || length >= uintptr(len(directory)) {
		os.Exit(43)
	}
	user := syscall.NewLazyDLL(syscall.UTF16ToString(directory[:length]) + `\user32.dll`)
	if err := user.Load(); err != nil {
		markError("load-user32", err)
		os.Exit(48)
	}
	mark("user32-loaded")
	instance, _, _ := kernel.NewProc("GetModuleHandleW").Call(0)
	name, _ := syscall.UTF16PtrFromString("F32DisposableProbe")
	title, _ := syscall.UTF16PtrFromString("F32 window preflight")
	postQuit := user.NewProc("PostQuitMessage")
	destroy := user.NewProc("DestroyWindow")
	defaultProc := user.NewProc("DefWindowProcW")
	class := windowClass{
		instance:   instance,
		background: 6, // COLOR_WINDOW + 1
		className:  name,
		windowProc: syscall.NewCallback(func(window, id, wParam, lParam uintptr) uintptr {
			switch id {
			case 0x113: // WM_TIMER
				destroy.Call(window)
				return 0
			case 2: // WM_DESTROY
				postQuit.Call(0)
				return 0
			}
			result, _, _ := defaultProc.Call(window, id, wParam, lParam)
			return result
		}),
	}
	atom, _, err := user.NewProc("RegisterClassW").Call(uintptr(unsafe.Pointer(&class)))
	if atom == 0 {
		markError("register-class", err)
		os.Exit(44)
	}
	mark("registered")
	const visibleOverlapped = 0x10cf0000
	window, _, err := user.NewProc("CreateWindowExW").Call(0, uintptr(unsafe.Pointer(name)),
		uintptr(unsafe.Pointer(title)), visibleOverlapped, 40, 40, 320, 160, 0, 0, instance, 0)
	if window == 0 {
		markError("create-window", err)
		os.Exit(45)
	}
	mark("created")
	if timer, _, _ := user.NewProc("SetTimer").Call(window, 1, 3500, 0); timer == 0 {
		os.Exit(47)
	}
	getMessage := user.NewProc("GetMessageW")
	dispatch := user.NewProc("DispatchMessageW")
	for {
		var msg message
		result, _, _ := getMessage.Call(uintptr(unsafe.Pointer(&msg)), 0, 0, 0)
		switch int32(result) {
		case -1:
			os.Exit(46)
		case 0:
			mark("closed")
			return
		}
		dispatch.Call(uintptr(unsafe.Pointer(&msg)))
	}
}
