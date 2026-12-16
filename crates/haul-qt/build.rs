use cxx_qt_build::{CxxQtBuilder, QmlModule};

fn main() {
    CxxQtBuilder::new_qml_module(QmlModule::new("org.haul.app").qml_files([
        "qml/Main.qml",
        "qml/ExplorePage.qml",
        "qml/SearchPage.qml",
        "qml/CategoryPage.qml",
        "qml/DetailsPage.qml",
        "qml/InstalledPage.qml",
        "qml/UpdatesPage.qml",
        "qml/SettingsPage.qml",
        "qml/AppCard.qml",
        "qml/AppRow.qml",
        "qml/Badge.qml",
        "qml/JobDialog.qml",
        "qml/FilePreview.qml",
        "qml/Breadcrumbs.qml",
    ]))
    .qt_module("Gui")
    .qt_module("Widgets")
    .qt_module("Network")
    .qt_module("Quick")
    .qt_module("QuickControls2")
    .files(["src/backend.rs"])
    .cpp_file("cpp/launcher.cpp")
    .build();
}
