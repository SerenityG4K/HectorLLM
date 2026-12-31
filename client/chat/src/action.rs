//! Demandes émises pendant le dessin du fil (barre d'actions, widgets), traitées
//! à la fin de l'image par le mode Chat.

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Envoyer un message (réponse à un widget « Votre choix »…).
    Send(String),
    Regenerate(String),
    /// Modifier un message de l'utilisateur et relancer la suite.
    Edit(String, String),
    Fork(String),
    DeleteMessage(String),
    /// Citer l'extrait sélectionné dans un message, en tête de la zone de saisie.
    Quote(String),
    /// Relire les messages d'une discussion (recherche approfondie terminée).
    Refresh(String),
    /// Lire le texte du résumé qu'on vient de déplier.
    ReadSummary,
}
