// Loads SoundBaboundMic.driver into this ordinary process through CFPlugIn,
// as coreaudiod would, and talks to it through the SDK's own declaration of
// the driver interface. It calls no Initialize and no IO and loads no audio
// server.
//
// Usage: load_bundle <bundle> <factory UUID> <device name>
// Prints "ok" and exits 0 when every check passes; otherwise prints the
// failed check to stderr and exits 1.

#include <CoreAudio/AudioServerPlugIn.h>
#include <CoreFoundation/CoreFoundation.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

#define CHECK(condition)                                                    \
    do {                                                                    \
        if (!(condition)) {                                                 \
            fprintf(stderr, "%s:%d: check failed: %s\n", __FILE__, __LINE__, \
                    #condition);                                            \
            return 1;                                                       \
        }                                                                   \
    } while (0)

// The device's object id (ids::DEVICE_OBJECT_ID).
static const AudioObjectID kDevice = 2;

static CFStringRef string(const char *text) {
    return CFStringCreateWithCString(NULL, text, kCFStringEncodingUTF8);
}

int main(int argc, const char *argv[]) {
    CHECK(argc == 4);

    CFURLRef url = CFURLCreateFromFileSystemRepresentation(
        NULL, (const UInt8 *)argv[1], (CFIndex)strlen(argv[1]), true);
    CHECK(url != NULL);
    CFPlugInRef plugIn = CFPlugInCreate(NULL, url);
    CHECK(plugIn != NULL);

    // Exactly one factory for the AudioServerPlugIn type: ours.
    CFArrayRef factories =
        CFPlugInFindFactoriesForPlugInTypeInPlugIn(kAudioServerPlugInTypeUUID, plugIn);
    CHECK(factories != NULL);
    CHECK(CFArrayGetCount(factories) == 1);
    CFUUIDRef factory = (CFUUIDRef)CFArrayGetValueAtIndex(factories, 0);
    CFStringRef expectedFactoryString = string(argv[2]);
    CFUUIDRef expectedFactory = CFUUIDCreateFromString(NULL, expectedFactoryString);
    CHECK(expectedFactory != NULL);
    CHECK(CFEqual(factory, expectedFactory));

    // A wrong type gives no instance.
    CHECK(CFPlugInInstanceCreate(NULL, factory, IUnknownUUID) == NULL);

    void *instance = CFPlugInInstanceCreate(NULL, factory, kAudioServerPlugInTypeUUID);
    CHECK(instance != NULL);
    AudioServerPlugInDriverRef driver = (AudioServerPlugInDriverRef)instance;
    CHECK(*driver != NULL);
    AudioServerPlugInDriverInterface *table = *driver;

    // QueryInterface takes the UUID by value; each success adds a reference.
    void *out = NULL;
    CHECK(table->QueryInterface(driver,
                                CFUUIDGetUUIDBytes(kAudioServerPlugInDriverInterfaceUUID),
                                &out) == S_OK);
    CHECK(out == (void *)driver);
    out = NULL;
    CHECK(table->QueryInterface(driver, CFUUIDGetUUIDBytes(IUnknownUUID), &out) == S_OK);
    CHECK(out == (void *)driver);
    CFUUIDRef random = CFUUIDCreate(NULL);
    out = (void *)driver;
    CHECK(table->QueryInterface(driver, CFUUIDGetUUIDBytes(random), &out) == E_NOINTERFACE);
    CHECK(out == NULL);
    CFRelease(random);

    // One reference from the factory and two from QueryInterface.
    CHECK(table->AddRef(driver) == 4);
    CHECK(table->Release(driver) == 3);

    pid_t pid = getpid();

    // The device name: a new CFString the caller releases.
    AudioObjectPropertyAddress name = {kAudioObjectPropertyName,
                                       kAudioObjectPropertyScopeGlobal,
                                       kAudioObjectPropertyElementMain};
    CHECK(table->HasProperty(driver, kDevice, pid, &name));
    UInt32 size = 0;
    CHECK(table->GetPropertyDataSize(driver, kDevice, pid, &name, 0, NULL, &size) == 0);
    CHECK(size == sizeof(CFStringRef));
    CFStringRef deviceName = NULL;
    UInt32 used = 0;
    CHECK(table->GetPropertyData(driver, kDevice, pid, &name, 0, NULL, size, &used,
                                 &deviceName) == 0);
    CHECK(used == sizeof(CFStringRef));
    CHECK(deviceName != NULL);
    CFStringRef expectedName = string(argv[3]);
    CHECK(CFStringCompare(deviceName, expectedName, 0) == kCFCompareEqualTo);
    CFRelease(expectedName);
    CFRelease(deviceName);

    // The nominal rate.
    AudioObjectPropertyAddress rate = {kAudioDevicePropertyNominalSampleRate,
                                       kAudioObjectPropertyScopeGlobal,
                                       kAudioObjectPropertyElementMain};
    CHECK(table->HasProperty(driver, kDevice, pid, &rate));
    size = 0;
    CHECK(table->GetPropertyDataSize(driver, kDevice, pid, &rate, 0, NULL, &size) == 0);
    CHECK(size == sizeof(Float64));
    Float64 nominal = 0;
    used = 0;
    CHECK(table->GetPropertyData(driver, kDevice, pid, &rate, 0, NULL, size, &used,
                                 &nominal) == 0);
    CHECK(used == sizeof(Float64));
    CHECK(nominal == 48000.0);

    // Release every reference; the count saturates at 0.
    CHECK(table->Release(driver) == 2);
    CHECK(table->Release(driver) == 1);
    CHECK(table->Release(driver) == 0);
    CHECK(table->Release(driver) == 0);

    CFRelease(expectedFactory);
    CFRelease(expectedFactoryString);
    CFRelease(factories);
    CFRelease(url);
    // The plug-in stays loaded: its instance is never freed.

    printf("ok\n");
    return 0;
}
