// A GTK 3 window for testing input: a menu bar (whose Dialog item opens a dialog),
// a text entry, a button and a scrolled list. It prints what it receives to stdout
// as "APP ..." lines, which end up in the compositor's stderr, including touchpad
// gestures.
//
// Build: cc -o gtk-test-app gtk-test-app.c $(pkg-config --cflags --libs gtk+-3.0)

#include <gtk/gtk.h>

static void report(const char *format, ...) {
    va_list args;
    va_start(args, format);
    printf("APP ");
    vprintf(format, args);
    printf("\n");
    fflush(stdout);
    va_end(args);
}

static void on_clicked(GtkButton *button, gpointer data) {
    static int count;
    report("button clicked %d", ++count);
}

static void on_menu_item(GtkMenuItem *item, gpointer data) {
    report("menu %s", gtk_menu_item_get_label(item));
}

static void on_dialog_response(GtkDialog *dialog, gint response, gpointer data) {
    report("dialog response %d", response);
    gtk_widget_destroy(GTK_WIDGET(dialog));
}

static void on_open_dialog(GtkMenuItem *item, gpointer window) {
    GtkWidget *dialog = gtk_dialog_new_with_buttons(
        "Test dialog", GTK_WINDOW(window), GTK_DIALOG_DESTROY_WITH_PARENT, "_OK",
        GTK_RESPONSE_OK, NULL);
    // No title bar, as for the main window
    gtk_window_set_decorated(GTK_WINDOW(dialog), FALSE);
    GtkWidget *content = gtk_dialog_get_content_area(GTK_DIALOG(dialog));
    gtk_container_add(GTK_CONTAINER(content), gtk_label_new("A dialog"));
    g_signal_connect(dialog, "response", G_CALLBACK(on_dialog_response), NULL);
    gtk_widget_show_all(dialog);
    report("dialog opened");
}

static void on_entry_changed(GtkEditable *editable, gpointer data) {
    report("entry \"%s\"", gtk_entry_get_text(GTK_ENTRY(editable)));
}

static gboolean on_key_press(GtkWidget *widget, GdkEventKey *event, gpointer data) {
    report("key %s state=%x", gdk_keyval_name(event->keyval), event->state & 0xff);
    return FALSE;
}

static gboolean on_button_press(GtkWidget *widget, GdkEventButton *event, gpointer data) {
    report("press button=%d type=%d at %.0f,%.0f", event->button, event->type, event->x,
           event->y);
    return FALSE;
}

static const char *phase_name(GdkTouchpadGesturePhase phase) {
    switch (phase) {
    case GDK_TOUCHPAD_GESTURE_PHASE_BEGIN:
        return "begin";
    case GDK_TOUCHPAD_GESTURE_PHASE_UPDATE:
        return "update";
    case GDK_TOUCHPAD_GESTURE_PHASE_END:
        return "end";
    default:
        return "cancel";
    }
}

// Touchpad gestures (GTK 3 has swipes and pinches, but no holds)
static gboolean on_event(GtkWidget *widget, GdkEvent *event, gpointer data) {
    if (event->type == GDK_TOUCHPAD_SWIPE) {
        GdkEventTouchpadSwipe *swipe = &event->touchpad_swipe;
        report("swipe %s fingers=%d by %.1f,%.1f", phase_name(swipe->phase), swipe->n_fingers,
               swipe->dx, swipe->dy);
    } else if (event->type == GDK_TOUCHPAD_PINCH) {
        GdkEventTouchpadPinch *pinch = &event->touchpad_pinch;
        report("pinch %s fingers=%d by %.1f,%.1f scale=%.2f turn=%.1f", phase_name(pinch->phase),
               pinch->n_fingers, pinch->dx, pinch->dy, pinch->scale,
               pinch->angle_delta * 180 / G_PI);
    }
    return FALSE;
}

static void on_scrolled(GtkAdjustment *adjustment, gpointer data) {
    report("scroll %.0f", gtk_adjustment_get_value(adjustment));
}

int main(int argc, char **argv) {
    gtk_init(&argc, &argv);
    // GNOME turns middle click paste off by default; the smoke test needs it
    g_object_set(gtk_settings_get_default(), "gtk-enable-primary-paste", TRUE, NULL);

    GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(window), "GTK test app");
    gtk_window_set_default_size(GTK_WINDOW(window), 400, 300);
    // GTK draws its own title bar with icons, and loading them fails in some
    // containers (see README.md)
    gtk_window_set_decorated(GTK_WINDOW(window), FALSE);
    g_signal_connect(window, "destroy", G_CALLBACK(gtk_main_quit), NULL);
    g_signal_connect(window, "key-press-event", G_CALLBACK(on_key_press), NULL);
    g_signal_connect(window, "button-press-event", G_CALLBACK(on_button_press), NULL);
    gtk_widget_add_events(window, GDK_TOUCHPAD_GESTURE_MASK);
    g_signal_connect(window, "event", G_CALLBACK(on_event), NULL);

    GtkWidget *box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 4);

    GtkWidget *menu_bar = gtk_menu_bar_new();
    GtkWidget *file = gtk_menu_item_new_with_mnemonic("_File");
    GtkWidget *menu = gtk_menu_new();
    const char *items[] = {"Open", "Save", "Quit"};
    for (size_t i = 0; i < G_N_ELEMENTS(items); i++) {
        GtkWidget *item = gtk_menu_item_new_with_label(items[i]);
        g_signal_connect(item, "activate", G_CALLBACK(on_menu_item), NULL);
        gtk_menu_shell_append(GTK_MENU_SHELL(menu), item);
    }
    // Last, so the other items keep their positions
    GtkWidget *dialog_item = gtk_menu_item_new_with_label("Dialog");
    g_signal_connect(dialog_item, "activate", G_CALLBACK(on_open_dialog), window);
    gtk_menu_shell_append(GTK_MENU_SHELL(menu), dialog_item);
    gtk_menu_item_set_submenu(GTK_MENU_ITEM(file), menu);
    gtk_menu_shell_append(GTK_MENU_SHELL(menu_bar), file);
    gtk_box_pack_start(GTK_BOX(box), menu_bar, FALSE, FALSE, 0);

    GtkWidget *entry = gtk_entry_new();
    g_signal_connect(entry, "changed", G_CALLBACK(on_entry_changed), NULL);
    gtk_box_pack_start(GTK_BOX(box), entry, FALSE, FALSE, 0);

    GtkWidget *button = gtk_button_new_with_label("Click me");
    g_signal_connect(button, "clicked", G_CALLBACK(on_clicked), NULL);
    gtk_box_pack_start(GTK_BOX(box), button, FALSE, FALSE, 0);

    GtkWidget *scrolled = gtk_scrolled_window_new(NULL, NULL);
    // A fixed height, so that the scroll unit (the page size to the power 2/3, 25
    // here) doesn't depend on the fonts
    gtk_scrolled_window_set_min_content_height(GTK_SCROLLED_WINDOW(scrolled), 125);
    gtk_scrolled_window_set_max_content_height(GTK_SCROLLED_WINDOW(scrolled), 125);
    GtkWidget *list = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);
    for (int i = 0; i < 100; i++) {
        char label[32];
        snprintf(label, sizeof label, "Row %d", i);
        gtk_box_pack_start(GTK_BOX(list), gtk_label_new(label), FALSE, FALSE, 0);
    }
    gtk_container_add(GTK_CONTAINER(scrolled), list);
    GtkAdjustment *adjustment =
        gtk_scrolled_window_get_vadjustment(GTK_SCROLLED_WINDOW(scrolled));
    g_signal_connect(adjustment, "value-changed", G_CALLBACK(on_scrolled), NULL);
    gtk_box_pack_start(GTK_BOX(box), scrolled, FALSE, FALSE, 0);

    gtk_container_add(GTK_CONTAINER(window), box);
    gtk_widget_show_all(window);
    gtk_main();
    return 0;
}
