package main

import (
	"encoding/json"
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
	if len(os.Args) != 2 && !(len(os.Args) == 3 && os.Args[2] == "--profile-folders") {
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
	systemDirectory := syscall.UTF16ToString(directory[:length])
	user := syscall.NewLazyDLL(systemDirectory + `\user32.dll`)
	if err := user.Load(); err != nil {
		markError("load-user32", err)
		os.Exit(48)
	}
	mark("user32-loaded")
	if len(os.Args) == 3 {
		writeKnownFolders(systemDirectory, os.Args[1]+".folders.json", mark, markError)
	}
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

func writeKnownFolders(directory, receipt string, mark func(string), markError func(string, error)) {
	shell := syscall.NewLazyDLL(directory + `\shell32.dll`)
	ole := syscall.NewLazyDLL(directory + `\ole32.dll`)
	for _, library := range []*syscall.LazyDLL{shell, ole} {
		if err := library.Load(); err != nil {
			markError("load-folder-api", err)
			os.Exit(49)
		}
	}
	getFolder := shell.NewProc("SHGetKnownFolderPath")
	free := ole.NewProc("CoTaskMemFree")
	ids := map[string]syscall.GUID{
		"profile":   {Data1: 0x5e6c858f, Data2: 0x0e22, Data3: 0x4760, Data4: [8]byte{0x9a, 0xfe, 0xea, 0x33, 0x17, 0xb6, 0x71, 0x73}},
		"documents": {Data1: 0xfdd39ad0, Data2: 0x238f, Data3: 0x46af, Data4: [8]byte{0xad, 0xb4, 0x6c, 0x85, 0x48, 0x03, 0x69, 0xc7}},
		"local":     {Data1: 0xf1b32785, Data2: 0x6fba, Data3: 0x4fcf, Data4: [8]byte{0x9d, 0x55, 0x7b, 0x8e, 0x7f, 0x15, 0x70, 0x91}},
		"roaming":   {Data1: 0x3eb685db, Data2: 0x65f9, Data3: 0x4cf6, Data4: [8]byte{0xa0, 0x3a, 0xe3, 0xef, 0x65, 0x72, 0x9f, 0x3d}},
	}
	folders := make(map[string]string, len(ids))
	for _, name := range []string{"profile", "documents", "local", "roaming"} {
		id := ids[name]
		var path *uint16
		// A null token resolves the known folder for the user actually running this process.
		result, _, _ := getFolder.Call(uintptr(unsafe.Pointer(&id)), 0x4000, 0, uintptr(unsafe.Pointer(&path)))
		if int32(result) < 0 || path == nil {
			free.Call(uintptr(unsafe.Pointer(path)))
			mark("folder-" + name + ":" + strconv.FormatUint(uint64(uint32(result)), 10))
			os.Exit(50)
		}
		var buffer []uint16
		for i := 0; i < 32768; i++ {
			value := *(*uint16)(unsafe.Add(unsafe.Pointer(path), i*2))
			if value == 0 {
				break
			}
			buffer = append(buffer, value)
		}
		free.Call(uintptr(unsafe.Pointer(path)))
		folders[name] = syscall.UTF16ToString(buffer)
		if len(buffer) == 0 || len(buffer) == 32768 {
			mark("folder-" + name)
			os.Exit(50)
		}
	}
	data, err := json.Marshal(folders)
	if err != nil || os.WriteFile(receipt, data, 0600) != nil {
		mark("write-folders")
		os.Exit(51)
	}
}
