/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <UI/Qt/Application.h>
#include <UI/Qt/CardDialog.h>
#include <UI/Qt/ChromeStyle.h>
#include <UI/Qt/SshPrompt.h>
#include <UI/Qt/StringUtils.h>

#include <QFontDatabase>
#include <QLabel>
#include <QLineEdit>
#include <QPushButton>
#include <QVBoxLayout>

namespace Ladybird {

class SshPromptDialog final : public CardDialog {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit SshPromptDialog(QString const& title)
        : CardDialog(Application::the().active_window_if_any(), title, title)
    {
    }

    // The user compares a fingerprint by eye, character by character, or copies it to where they have it from.
    void add_fingerprint(QString const& text)
    {
        auto& field = add_field("Fingerprint");
        field.setObjectName("LadybirdSshPromptFingerprint");
        field.setFont(QFontDatabase::systemFont(QFontDatabase::FixedFont));
        field.setReadOnly(true);
        field.setFocusPolicy(Qt::ClickFocus);
        field.setText(text);
        field.setCursorPosition(0);
    }

    QLineEdit& add_secret_field(QString const& name)
    {
        m_secret_field = &add_field(name);
        m_secret_field->setEchoMode(QLineEdit::Password);
        return *m_secret_field;
    }

    void add_error(QString const& text)
    {
        auto* label = create_card_dialog_label(text, &card());
        label->setObjectName("LadybirdSshPromptError");
        content_layout().addWidget(label);
    }

private:
    virtual QString content_style_sheet() const override { return ChromeStyle::ssh_prompt_style_sheet(palette()); }

    virtual void will_open() override
    {
        if (m_secret_field)
            m_secret_field->setFocus();
    }

    QLineEdit& add_field(QString const& name)
    {
        auto* field = new QLineEdit(&card());
        field->setAccessibleName(name);
        // The platform style lays out a field by a frame of its own, which would shift it from the text above.
        field->setAttribute(Qt::WA_LayoutUsesWidgetRect);
        content_layout().addWidget(field);
        return *field;
    }

    QLineEdit* m_secret_field { nullptr };
};

// NB: All of it is plain text from the Hub, and parts of it are what a host sent.
void show_ssh_prompt(Hub::SshPrompt const& prompt, IPC::Reply<bool, String> reply)
{
    auto* dialog = new SshPromptDialog(qstring_from_ak_string(prompt.title));
    reply.on_cancelled([dialog] { dialog->close(); });
    dialog->add_text(qstring_from_ak_string(prompt.text));
    if (prompt.fingerprint.has_value())
        dialog->add_fingerprint(qstring_from_ak_string(*prompt.fingerprint));
    auto* field = prompt.asks_for_secret ? &dialog->add_secret_field(qstring_from_ak_string(prompt.text)) : nullptr;
    if (prompt.error.has_value())
        dialog->add_error(qstring_from_ak_string(*prompt.error));

    dialog->add_dismiss_button("Cancel");
    auto& accept_button = dialog->add_accept_button(qstring_from_ak_string(prompt.accept_label), CardDialog::IsPrimary::Yes);
    if (field) {
        accept_button.setDefault(true);
        accept_button.setEnabled(false);
        QObject::connect(field, &QLineEdit::textChanged, &accept_button, [&accept_button](QString const& text) { accept_button.setEnabled(!text.isEmpty()); });
    }

    QObject::connect(dialog, &QDialog::accepted, dialog, [field, reply = move(reply)] {
        reply(true, field ? ak_string_from_qstring(field->text()) : String {});
    });
    dialog->present();
}

}
