<?php

namespace Fixture;

final class Grid
{
    private string $templateField = '';

    public function setTemplateField(string $templateField): void
    {
        $this->templateField = $templateField;
    }

    public function getTemplateField(): string
    {
        return $this->templateField;
    }
}
