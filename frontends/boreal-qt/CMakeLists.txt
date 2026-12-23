# SPDX-FileCopyrightText: 2026 Jrixalo
# SPDX-License-Identifier: GPL-3.0-or-later
cmake_minimum_required(VERSION 3.22)

project(boreal-qt
    VERSION 0.3.7
    DESCRIPTION "Thin Qt6/QML KDE Plasma Wayland frontend for Boreal (dev.boreal.Store1)"
    LANGUAGES CXX
)

include(GNUInstallDirs)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

set(CMAKE_AUTOMOC ON)
set(CMAKE_AUTORCC ON)

find_package(Qt6 6.5 REQUIRED COMPONENTS
    Core
    Gui
    Quick
    QuickControls2
    DBus
)

qt_standard_project_setup(REQUIRES 6.5)

find_package(KF6Kirigami QUIET)

add_executable(boreal-qt
    src/main.cpp
    src/BorealClient.h
    src/BorealClient.cpp
    qml.qrc
)

target_link_libraries(boreal-qt PRIVATE
    Qt6::Core
    Qt6::Gui
    Qt6::Quick
    Qt6::QuickControls2
    Qt6::DBus
)

target_compile_definitions(boreal-qt PRIVATE
    BOREAL_QT_VERSION="${PROJECT_VERSION}"
    QT_NO_CAST_FROM_ASCII
    QT_NO_CAST_TO_ASCII
)

if(KF6Kirigami_FOUND)
    message(STATUS "Boreal Qt: KF6Kirigami ${KF6Kirigami_VERSION} found — enabling BOREAL_HAS_KIRIGAMI=1")
    target_compile_definitions(boreal-qt PRIVATE BOREAL_HAS_KIRIGAMI=1)
    if(TARGET KF6::Kirigami)
        target_link_libraries(boreal-qt PRIVATE KF6::Kirigami)
    elseif(TARGET KF6::KirigamiPlatform)
        target_link_libraries(boreal-qt PRIVATE KF6::KirigamiPlatform)
    endif()
else()
    message(STATUS "Boreal Qt: KF6Kirigami CMake package not found — compiling with native QtQuick.Controls Breeze/SystemPalette integration")
    target_compile_definitions(boreal-qt PRIVATE BOREAL_HAS_KIRIGAMI=0)
endif()

if(CMAKE_CXX_COMPILER_ID MATCHES "GNU|Clang")
    target_compile_options(boreal-qt PRIVATE -Wall -Wextra -Wpedantic)
endif()

install(TARGETS boreal-qt
    RUNTIME DESTINATION ${CMAKE_INSTALL_BINDIR}
)

install(FILES dev.boreal.StoreQt.desktop
    DESTINATION ${CMAKE_INSTALL_DATADIR}/applications
)
