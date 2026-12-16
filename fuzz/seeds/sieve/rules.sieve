require ["fileinto", "imap4flags", "copy", "vacation", "regex", "body", "date", "relational"];
# Reglas de IureDesk
if allof (address :domain :is "from" "example.com", header :contains "subject" ["Factura", "Invoice"]) {
    fileinto :copy "INBOX/Facturas";
    addflag "\\Seen";
    stop;
} elsif anyof (header :regex "list-id" "<.*\\.lists\\.example\\.org>", size :over 5M) {
    fileinto "Trash";
} elsif body :text :contains "urgente" {
    setflag "\\Flagged";
}
vacation :days 7 :subject "Fuera de la oficina" :addresses ["yo@example.com"] text:
Regreso el lunes.
.
;
