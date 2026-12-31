<?php

namespace Fixture;

use Symfony\Bundle\FrameworkBundle\Controller\AbstractController;
use Symfony\Component\HttpFoundation\Response;

final class Pages extends AbstractController
{
    public function home(): Response
    {
        return $this->show('home');
    }

    public function about(): Response
    {
        // This page replaced 'commented.html.twig'.
        return $this->show('about');
    }

    private function show(string $page): Response
    {
        return $this->render('pages/' . $page . '.html.twig');
    }

    public function grid(Grid $grid): void
    {
        $grid->setTemplateField('grid/price.html.twig');
    }

    public function mail(string $kind, bool $short): string
    {
        $template = 'mail/';
        $template .= $kind;
        if ($short) {
            $template .= '-short';
        }
        $template .= '.html.twig';

        return $template;
    }

    public function contact(): Response
    {
        return $this->render('pages/contact.html.twig');
    }
}
