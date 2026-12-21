<?php

namespace Fixture;

final class Event
{
    private string $name;

    public function __construct(string $name = '')
    {
        $this->name = $name;
    }

    public function key(): string
    {
        return implode('.', ['fixture', $this->name()]);
    }

    private function name(): string
    {
        return $this->name;
    }
}
