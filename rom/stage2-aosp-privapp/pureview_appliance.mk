# ==============================================================================
# Stage-2 Minimal AOSP 10 / Treble GSI Product Overlay for Nokia 9 PureView
# Target Hardware: AOP_sprout (beholder, sdm845, 6GB RAM, Stock Android 10 Vendor)
# Purpose: Wi-Fi + Bluetooth + PureView Camera Appliance ONLY (No Telephony/GMS)
# ==============================================================================

# Base on minimal AOSP arm64 A/B Treble target (VNDK 29 matches stock Android 10 /vendor)
$(call inherit-product, $(SRC_TARGET_DIR)/product/core_64_bit.mk)
$(call inherit-product, $(SRC_TARGET_DIR)/product/handheld_system.mk)

PRODUCT_NAME := pureview_aop_camera
PRODUCT_DEVICE := generic_arm64_ab
PRODUCT_BRAND := Nokia
PRODUCT_MODEL := Nokia 9 PureView Camera OS
PRODUCT_MANUFACTURER := HMD Global

# Core Camera Appliance + Connectivity Packages Only
PRODUCT_PACKAGES += \
    PureViewAppliance \
    privapp-permissions-pureview.xml \
    Settings \
    SystemUI \
    MediaProvider \
    DocumentsUI \
    Bluetooth \
    WifiOverlay

# Copy Snapdragon 845 camera performance & radio lockdown init script
PRODUCT_COPY_FILES += \
    packages/apps/PureViewAppliance/init.aop.camera_perf.rc:$(TARGET_COPY_OUT_SYSTEM)/etc/init/init.aop.camera_perf.rc

# Disable Telephony / RIL / CellBroadcast / VoLTE daemons in system properties
PRODUCT_SYSTEM_DEFAULT_PROPERTIES += \
    ro.radio.noril=yes \
    ro.carrier=wifi-only \
    persist.radio.noril=1 \
    config.disable_telephony=true \
    persist.camera.HAL3.enabled=1 \
    camera.disable_zsl_mode=0 \
    dalvik.vm.heapgrowthlimit=384m \
    dalvik.vm.heapsize=512m
